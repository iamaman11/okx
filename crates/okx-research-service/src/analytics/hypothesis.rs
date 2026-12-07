//! Pinned causal condition and independent outcome on the same decision grid.
//! All computation belongs to existing Strategy Core and Research CPU owner.
use super::{cursor, graph_sources, graph_sources::GraphSourceEvidence, multivariate, result, *};
use okx_strategy_core::query_plan::CompositionRevisions;
use okx_strategy_core::{
    event_study::{CheckedCausalCondition, EventCondition},
    hypothesis::{
        CheckedOutcomeFamily, CheckedOutcomeStudy, ContrastEstimand, DecisionPartition,
        FAMILY_INFERENCE_METHOD, FamilyConditionInput, FamilyInference, HypothesisObservation,
        HypothesisResult, HypothesisSummary, MARGINAL_INFERENCE_METHOD, OutcomeUnit, OutcomeValue,
    },
    joint_series::ClosedJoinCoverage,
    multivariate::CheckedMultivariate,
    query_plan::{MAX_COMPOSITION_WORK_UNITS, SeriesUnitRule, Unit, validate_single_result_unit},
    time_series::ClosedRange,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(super) const SCHEMA: &str = "okx.research.hypothesis-result/v3";
const CODE_VERSION: &str = "hypothesis/3.shared-marginal-and-frozen-holdout-periods";
const QUALITY: &str = "counterfactual_closed_bar_only_publication_time_unverified";
const INVALID: &str = "HYPOTHESIS_RESULT_MANIFEST_INVALID";
const PAGE_CAPACITY: usize = 50;
const COHORT_ROWS: usize = 4;

pub(super) mod numeric;

pub(super) fn capabilities() -> Value {
    json!({
        "action":"hypothesis_study",
        "mcp_tool":"research.hypothesis_study",
        "version":HYPOTHESIS_STUDY_VERSION,
        "result_schema":SCHEMA,
        "numeric_predictor":{
            "version":NUMERIC_HYPOTHESIS_VERSION,"result_schema":numeric::SCHEMA,
            "condition":["native","multivariate"],"output":"causal_numeric_unit",
            "method":"descriptive_pearson_and_train_only_ols",
            "min_train_pairs":okx_strategy_core::hypothesis::MIN_NUMERIC_TRAIN_PAIRS,
            "baseline":"frozen_train_mean","holdout_periods":"descriptive",
            "minimum_effect_bps":"not_applicable","family_holm":"not_applicable",
            "crossing":"binary_indicator_not_probability_model",
            "statistical_significance_verified":false
        },
        "condition":["native","multivariate"],
        "outcome_source":"independent_sha256_verified_analytical_source_exact_decision_grid",
        "products":["spot","linear_swap","linear_futures"],
        "outcomes":["terminal_return","maximum_upward_excursion","maximum_downward_excursion",
            "close_path_drawdown","first_level_crossing"],
        "validation":"fixed_closed_time_split_full_horizon_purge",
        "holdout_periods":{"optional":true,"min":2,"max":4,"partition":"equal_contiguous_grid",
            "purge":"each_period_tail","purpose":"descriptive_robustness_not_additional_tests"},
        "minimum_effect_bps":{"optional":true,"min":1,"unit":"basis_points_of_contrast_ratio",
            "crossing_probability_max":10000,"purpose":"descriptive_nominal_interval_band"},
        "inference":{"method":MARGINAL_INFERENCE_METHOD,"partition":"pooled_holdout",
            "null":"observed_case_contrast_equals_zero","alternative":"two_sided",
            "assumptions_verified":false,"confidence_intervals":"marginal_95"},
        "cohorts":["train","holdout","train_disjoint_horizons","holdout_disjoint_horizons"],
        "uncertainty":{"method":"observed_case_bartlett_hac",
            "lag_horizon_multipliers":[1,2,4],"lag_selection":"fixed_roster_no_selection",
            "estimand":"event_minus_non_event_mean_or_crossing_probability",
            "sample_counts":"observed_event_non_event_and_omitted",
            "multiple_testing_control":"not_performed"},
        "result_views":["summary","export"],
        "max_bars":MAX_MULTIVARIATE_BARS,
        "data_mode":"counterfactual",
        "independent_samples_assumed":false,
        "statistical_significance_verified":false,
        "historical_publication_verified":false,
        "trading_authority":false,
    })
}

fn range(port: &JointPinnedPort) -> Result<ClosedRange, String> {
    ClosedRange::strict(port.start_ms, port.end_ms, port.timeframe_ms).map_err(str::to_owned)
}

enum CheckedCondition {
    Native(CheckedCausalCondition),
    Multivariate(CheckedMultivariate),
}

impl CheckedCondition {
    fn estimated_work_units(&self) -> u64 {
        match self {
            Self::Native(checked) => checked.estimated_work_units(),
            Self::Multivariate(checked) => checked.estimated_work_units(),
        }
    }
}

fn compile(study: &HypothesisStudySpec) -> Result<(CheckedCondition, CheckedOutcomeStudy), String> {
    compile_typed(study).map_err(Into::into)
}

fn compile_typed(
    study: &HypothesisStudySpec,
) -> Result<(CheckedCondition, CheckedOutcomeStudy), CompositionAdmissionError> {
    study.validate()?;
    if study.is_numeric() {
        return Err("hypothesis.condition:EVENT_STUDY_REQUIRED".into());
    }
    let range = range(&study.outcome_dataset)?;
    let outcome = CheckedOutcomeStudy::compile(study.outcome.clone(), range)?;
    let (condition, work) = match &study.condition {
        HypothesisConditionSpec::Native { graph, .. } => {
            let checked = CheckedCausalCondition::compile_typed(graph, range)?;
            let work = checked.estimated_work_units();
            (CheckedCondition::Native(checked), work)
        }
        HypothesisConditionSpec::Multivariate { study } => {
            let checked = multivariate::compile_typed(study)?;
            if checked.output_units().len() != 1 {
                return Err("hypothesis.condition:SINGLE_CONDITION_REQUIRED".into());
            }
            let unit = *checked
                .output_units()
                .values()
                .next()
                .ok_or("hypothesis.condition:SINGLE_CONDITION_REQUIRED")?;
            validate_single_result_unit(unit, SeriesUnitRule::BooleanOrEvent)?;
            let work = checked.estimated_work_units();
            (CheckedCondition::Multivariate(checked), work)
        }
    };
    if work
        .checked_add(outcome.estimated_work_units())
        .is_none_or(|total| total > MAX_COMPOSITION_WORK_UNITS)
    {
        return Err("hypothesis:COMBINED_WORK_LIMIT".into());
    }
    Ok((condition, outcome))
}

pub(super) fn preflight(
    store: &ResearchArtifactStore,
    study: &HypothesisStudySpec,
) -> Result<(), CompositionAdmissionError> {
    if study.is_numeric() {
        numeric::compile(study)?;
    } else {
        compile_typed(study)?;
    }
    match &study.condition {
        HypothesisConditionSpec::Native { dataset, .. } => graph_sources::verify(store, dataset)?,
        HypothesisConditionSpec::Multivariate { study } => {
            multivariate::verify_sources(store, study)?
        }
    }
    graph_sources::verify(store, &study.outcome_dataset).map_err(Into::into)
}

#[derive(Debug, PartialEq)]
struct Evaluation {
    condition_sources: BTreeMap<String, GraphSourceEvidence>,
    alignment: BTreeMap<String, ClosedJoinCoverage>,
    outcome_source: GraphSourceEvidence,
    result: HypothesisResult,
}

struct ConditionEvaluation {
    conditions: Vec<EventCondition>,
    sources: BTreeMap<String, GraphSourceEvidence>,
    alignment: BTreeMap<String, ClosedJoinCoverage>,
}

fn evaluate_condition(
    store: &ResearchArtifactStore,
    study: &HypothesisStudySpec,
    checked: CheckedCondition,
    mut cancelled: impl FnMut() -> bool,
) -> Result<ConditionEvaluation, String> {
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let (conditions, sources, alignment) = match (&study.condition, checked) {
        (HypothesisConditionSpec::Native { dataset, .. }, CheckedCondition::Native(checked)) => {
            let (source, bars) = graph_sources::load(store, dataset)?;
            (
                checked.evaluate(&bars, &mut cancelled)?,
                BTreeMap::from([("native".into(), source)]),
                BTreeMap::new(),
            )
        }
        (
            HypothesisConditionSpec::Multivariate { study },
            CheckedCondition::Multivariate(checked),
        ) => {
            let evaluated = multivariate::evaluate_checked(store, study, checked, &mut cancelled)?;
            let step = &study.graph.result_steps[0];
            let conditions = evaluated
                .rows
                .iter()
                .map(|row| EventCondition::from_projection(row.outputs[step]))
                .collect::<Result<Vec<_>, _>>()?;
            let alignment = evaluated
                .sources
                .iter()
                .map(|(name, source)| (name.clone(), source.coverage))
                .collect();
            let sources = evaluated
                .sources
                .into_iter()
                .map(|(name, source)| (name, source.source))
                .collect();
            (conditions, sources, alignment)
        }
        _ => return Err("HYPOTHESIS_CHECKED_CONDITION_MISMATCH".into()),
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    Ok(ConditionEvaluation {
        conditions,
        sources,
        alignment,
    })
}

fn evaluate(
    store: &ResearchArtifactStore,
    study: &HypothesisStudySpec,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Evaluation, String> {
    let (checked, outcome) = compile(study)?;
    let condition = evaluate_condition(store, study, checked, &mut cancelled)?;
    let (outcome_source, bars) = graph_sources::load(store, &study.outcome_dataset)?;
    let result = outcome.evaluate(&condition.conditions, &bars, cancelled)?;
    Ok(Evaluation {
        condition_sources: condition.sources,
        alignment: condition.alignment,
        outcome_source,
        result,
    })
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HypothesisRoot {
    kind: String,
    schema: String,
    code_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_revisions: Option<CompositionRevisions>,
    quality: String,
    study: HypothesisStudySpec,
    condition_sources: BTreeMap<String, GraphSourceEvidence>,
    alignment: BTreeMap<String, ClosedJoinCoverage>,
    outcome_source: GraphSourceEvidence,
    summary: HypothesisSummary,
    row_pages: Vec<ArtifactId>,
    total_rows: usize,
}

fn hypothesis_graphs(
    study: &HypothesisStudySpec,
) -> Vec<&okx_strategy_core::query_plan::CompositionRequest> {
    match &study.condition {
        HypothesisConditionSpec::Native { graph, .. } => vec![graph],
        HypothesisConditionSpec::Multivariate { study } => {
            multivariate::study_graphs(study).collect()
        }
    }
}

fn valid_uncertainty(
    partition: &okx_strategy_core::hypothesis::PartitionSummary,
    horizon: usize,
    crossing: bool,
) -> bool {
    let count = |cohort: &okx_strategy_core::hypothesis::OutcomeDistribution| {
        cohort
            .observed
            .count
            .checked_add(if crossing { cohort.right_censored } else { 0 })
    };
    let (Some(events), Some(non_events)) = (
        count(&partition.all.events),
        count(&partition.all.non_events),
    ) else {
        return false;
    };
    partition
        .uncertainty
        .valid(horizon, partition.all.decisions, events, non_events)
}

impl HypothesisRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA || self.code_version != CODE_VERSION {
            return Err("HYPOTHESIS_RESULT_VERSION_UNSUPPORTED".into());
        }
        compile(&self.study)?;
        let range = range(&self.study.outcome_dataset)?;
        let horizon = usize::from(self.study.outcome.horizon_bars);
        let crossing = matches!(
            self.study.outcome.outcome,
            okx_strategy_core::hypothesis::FutureOutcome::FirstLevelCrossing { .. }
        );
        let (unit, estimand) = if crossing {
            (
                OutcomeUnit::Bars,
                ContrastEstimand::CrossingProbabilityDifference,
            )
        } else {
            (OutcomeUnit::Ratio, ContrastEstimand::MeanOutcomeDifference)
        };
        let split = ((self.study.outcome.train_end_closed_ms - range.start_ms) / range.timeframe_ms)
            as usize;
        let windows =
            self.study
                .outcome
                .holdout_windows(range.start_ms, range.end_ms, range.timeframe_ms)?;
        let profile = self.summary.holdout.uncertainty;
        if !self.summary.holdout_inference.valid(
            horizon,
            profile.decisions,
            profile.event_observations,
            profile.non_event_observations,
        ) || windows.len() != self.summary.holdout_periods.len()
        {
            return Err(INVALID.into());
        }
        for ((start, end), period) in windows.into_iter().zip(&self.summary.holdout_periods) {
            let decisions = ((end - start) / range.timeframe_ms) as usize - horizon;
            let count = |cohort: &okx_strategy_core::hypothesis::OutcomeDistribution| {
                cohort
                    .observed
                    .count
                    .checked_add(if crossing { cohort.right_censored } else { 0 })
            };
            let (Some(events), Some(non_events)) = (
                count(&period.cohorts.events),
                count(&period.cohorts.non_events),
            ) else {
                return Err(INVALID.into());
            };
            if period.start_ms != start
                || period.end_ms != end
                || period.purged_tail_decisions != horizon
                || period.cohorts.decisions != decisions
                || !period
                    .uncertainty
                    .valid(horizon, decisions, events, non_events)
            {
                return Err(INVALID.into());
            }
        }
        if self.kind != "hypothesis_study"
            || self.quality != QUALITY
            || self.total_rows != range.expected_bars as usize
            || self.row_pages.len() != self.total_rows.div_ceil(PAGE_CAPACITY)
            || self.summary.range != range
            || self.summary.spec != self.study.outcome
            || self.summary.unit != unit
            || self.summary.contrast_unit != OutcomeUnit::Ratio
            || self.summary.contrast_estimand != estimand
            || self.summary.independent_samples_assumed
            || self.summary.statistical_significance_verified
            || !valid_uncertainty(&self.summary.train, horizon, crossing)
            || !valid_uncertainty(&self.summary.holdout, horizon, crossing)
            || self.summary.disjoint_stride_bars != self.study.outcome.horizon_bars
            || self.summary.purged_decisions != horizon
            || self.summary.unconfirmed_tail_decisions != horizon
            || self.summary.train.all.decisions != split - horizon
            || self.summary.holdout.all.decisions != self.total_rows - split - horizon
            || self.summary.train.disjoint_horizons.decisions != (split - horizon).div_ceil(horizon)
            || self.summary.holdout.disjoint_horizons.decisions
                != (self.total_rows - split - horizon).div_ceil(horizon)
            || !self.outcome_source.matches(&self.study.outcome_dataset)
        {
            return Err(INVALID.into());
        }
        validate_sources(
            &self.study,
            &self.condition_sources,
            &self.alignment,
            self.total_rows,
        )
    }

    fn validate_row(&self, index: usize, row: &HypothesisObservation) -> Result<(), String> {
        let range = self.summary.range;
        let horizon = usize::from(self.study.outcome.horizon_bars);
        let split = ((self.study.outcome.train_end_closed_ms - range.start_ms) / range.timeframe_ms)
            as usize;
        let end = index + horizon;
        let expected = if index < split {
            if end < split {
                DecisionPartition::Train
            } else {
                DecisionPartition::Purged
            }
        } else if end < self.total_rows {
            DecisionPartition::Holdout
        } else {
            DecisionPartition::UnconfirmedTail
        };
        let origin = if expected == DecisionPartition::Train {
            0
        } else {
            split
        };
        let selected = matches!(
            expected,
            DecisionPartition::Train | DecisionPartition::Holdout
        ) && (index - origin).is_multiple_of(horizon);
        let value_valid = match row.outcome {
            OutcomeValue::Purged => expected == DecisionPartition::Purged,
            OutcomeValue::HorizonUnconfirmed => expected == DecisionPartition::UnconfirmedTail,
            OutcomeValue::Observed { value } => {
                value.is_finite()
                    && matches!(
                        expected,
                        DecisionPartition::Train | DecisionPartition::Holdout
                    )
            }
            _ => matches!(
                expected,
                DecisionPartition::Train | DecisionPartition::Holdout
            ),
        };
        if row.decision_closed_ms != range.start_ms + (index as u64 + 1) * range.timeframe_ms
            || row.horizon_closed_ms
                != (end < self.total_rows)
                    .then(|| range.start_ms + (end as u64 + 1) * range.timeframe_ms)
            || row.partition != expected
            || row.disjoint_horizon_sample != selected
            || !value_valid
        {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

fn validate_sources(
    study: &HypothesisStudySpec,
    condition_sources: &BTreeMap<String, GraphSourceEvidence>,
    alignment: &BTreeMap<String, ClosedJoinCoverage>,
    total_rows: usize,
) -> Result<(), String> {
    match &study.condition {
        HypothesisConditionSpec::Native { dataset, .. } => {
            if condition_sources.len() != 1
                || !alignment.is_empty()
                || !condition_sources
                    .get("native")
                    .is_some_and(|source| source.matches(dataset))
            {
                return Err(INVALID.into());
            }
        }
        HypothesisConditionSpec::Multivariate { study } => {
            if condition_sources.len() != study.ports.len() || alignment.len() != study.ports.len()
            {
                return Err(INVALID.into());
            }
            for port in &study.ports {
                if !condition_sources
                    .get(&port.name)
                    .is_some_and(|source| source.matches(&port.dataset))
                    || !alignment
                        .get(&port.name)
                        .is_some_and(|coverage| coverage.decisions == total_rows)
                {
                    return Err(INVALID.into());
                }
            }
        }
    }
    Ok(())
}

impl AnalyticsService {
    pub(super) async fn execute_hypothesis_study(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_hypothesis_study()?;
        let ResearchRequest::HypothesisStudy { study, .. } = request else {
            return Err("HYPOTHESIS_REQUEST_KIND_MISMATCH".into());
        };
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                if study.is_numeric() {
                    return numeric::execute(&store, *study, cancelled);
                }
                let evaluated = evaluate(&store, &study, cancelled)?;
                publish_member(&store, *study, evaluated, cancelled)
            })
            .await
    }
}

fn publish_member(
    store: &ResearchArtifactStore,
    study: HypothesisStudySpec,
    evaluated: Evaluation,
    mut cancelled: impl FnMut() -> bool,
) -> Result<String, String> {
    let mut row_pages = Vec::new();
    for page in evaluated.result.rows.chunks(PAGE_CAPACITY) {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let (id, _) = store
            .publish_evidence(&page)
            .map_err(|error| error.to_string())?;
        row_pages.push(ArtifactId::try_from(id).map_err(|error| error.to_string())?);
    }
    let root = HypothesisRoot {
        kind: "hypothesis_study".into(),
        schema: SCHEMA.into(),
        code_version: CODE_VERSION.into(),
        operation_revisions: Some(CompositionRevisions::capture(hypothesis_graphs(&study))),
        quality: QUALITY.into(),
        study,
        condition_sources: evaluated.condition_sources,
        alignment: evaluated.alignment,
        outcome_source: evaluated.outcome_source,
        summary: evaluated.result.summary,
        row_pages,
        total_rows: evaluated.result.rows.len(),
    };
    root.validate()?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    Ok(store
        .publish_evidence(&root)
        .map_err(|error| error.to_string())?
        .0)
}

fn recipe(study: &HypothesisStudySpec) -> Result<Vec<Value>, String> {
    match &study.condition {
        HypothesisConditionSpec::Native { graph, .. } => Ok(graph
            .steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                json!({"port":null,"step_index":index,"step":step,
                "result_ordinal":graph.result_steps.iter().position(|name| name == &step.id)})
            })
            .collect()),
        HypothesisConditionSpec::Multivariate { study } => multivariate::recipe_steps(study)
            .into_iter()
            .map(|step| serde_json::to_value(step).map_err(|error| error.to_string()))
            .collect(),
    }
}

fn verify_member(
    store: &ResearchArtifactStore,
    root: &HypothesisRoot,
) -> Result<HypothesisResult, String> {
    CompositionRevisions::require(
        root.operation_revisions.as_ref(),
        hypothesis_graphs(&root.study),
    )?;
    let replayed = evaluate(store, &root.study, || false)?;
    if replayed.condition_sources != root.condition_sources
        || replayed.alignment != root.alignment
        || replayed.outcome_source != root.outcome_source
        || replayed.result.summary != root.summary
        || replayed.result.rows.len() != root.total_rows
    {
        return Err("HYPOTHESIS_REEXECUTION_MISMATCH".into());
    }
    for (index, page) in root.row_pages.iter().enumerate() {
        let rows: Vec<HypothesisObservation> = result::read_bounded_evidence(store, page)?;
        let start = index * PAGE_CAPACITY;
        let end = (start + PAGE_CAPACITY).min(replayed.result.rows.len());
        if rows.as_slice() != &replayed.result.rows[start..end] {
            return Err("HYPOTHESIS_REEXECUTION_MISMATCH".into());
        }
    }
    Ok(replayed.result)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    expires_at_ms: Option<u64>,
    root: &HypothesisRoot,
    cursor: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    let offset = cursor.map_or(0, |token| token.offset);
    if limit == 0 {
        return Err("INVALID_RESULT_LIMIT".into());
    }
    let mut header = json!({
        "schema":SCHEMA,"job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "quality":root.quality,"condition_sources":root.condition_sources,"alignment":root.alignment,
        "outcome_source":root.outcome_source,"outcome":root.study.outcome,"unit":root.summary.unit,
        "contrast_unit":root.summary.contrast_unit,"contrast_estimand":root.summary.contrast_estimand,
        "decision_range":root.summary.range,"purged_decisions":root.summary.purged_decisions,
        "unconfirmed_tail_decisions":root.summary.unconfirmed_tail_decisions,
        "disjoint_stride_bars":root.summary.disjoint_stride_bars,
        "independent_samples_assumed":false,"statistical_significance_verified":false,
        "uncertainty_method":"observed_case_bartlett_hac_fixed_horizon_multipliers_1_2_4",
        "inference_method":MARGINAL_INFERENCE_METHOD,
        "inference":root.summary.holdout_inference,
        "inference_assumptions_verified":false,
        "holdout_period_count":root.summary.holdout_periods.len(),
        "practical_effect":root.study.outcome.minimum_effect_bps.map(|bps| json!({
            "minimum_effect_bps":bps,
            "status":root.summary.holdout_inference.estimate.practical_effect(bps),
            "equivalence_test_performed":false
        })),
        "period_inference":"descriptive_only_pooled_inference_unchanged",
        "multiple_testing_control":"not_performed",
        "trading_authority":false,
    });
    let (rows, total) = match view {
        ResearchResultView::Summary => {
            let summary_count = COHORT_ROWS + root.summary.holdout_periods.len();
            let total = root.total_rows + summary_count;
            if offset >= total {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            let cohorts = [
                (
                    "train",
                    &root.summary.train.all,
                    Some(root.summary.train.uncertainty),
                ),
                (
                    "holdout",
                    &root.summary.holdout.all,
                    Some(root.summary.holdout.uncertainty),
                ),
                (
                    "train_disjoint_horizons",
                    &root.summary.train.disjoint_horizons,
                    None,
                ),
                (
                    "holdout_disjoint_horizons",
                    &root.summary.holdout.disjoint_horizons,
                    None,
                ),
            ];
            let mut rows = cohorts.into_iter().skip(offset).take(limit as usize)
                .map(|(partition, summary, uncertainty)| json!({"kind":"cohort","partition":partition,"summary":summary,"uncertainty":uncertainty}))
                .collect::<Vec<_>>();
            if offset + rows.len() < summary_count {
                rows.extend(
                    root.summary
                        .holdout_periods
                        .iter()
                        .skip((offset + rows.len()).saturating_sub(COHORT_ROWS))
                        .take(limit as usize - rows.len())
                        .map(|period| json!({"kind":"holdout_period","period":period})),
                );
            }
            let row_offset = (offset + rows.len()).saturating_sub(summary_count);
            let remaining = limit as usize - rows.len();
            if remaining > 0 && row_offset < root.total_rows {
                let observed: Vec<HypothesisObservation> = result::read_page_window(
                    store,
                    &root.row_pages,
                    root.total_rows,
                    PAGE_CAPACITY,
                    row_offset,
                    remaining as u16,
                    row_offset > 0,
                )?;
                for (index, row) in observed.iter().enumerate() {
                    root.validate_row(row_offset + index, row)?;
                    rows.push(json!({"kind":"observation","observation":row}));
                }
            }
            header["view"] = json!("summary");
            header["total_observations"] = json!(root.total_rows);
            (rows, total)
        }
        ResearchResultView::Export => {
            let mut steps = recipe(&root.study)?;
            steps.extend(
                root.summary
                    .holdout_periods
                    .iter()
                    .map(|period| json!({"kind":"holdout_period","period":period})),
            );
            if offset >= steps.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            verify_member(store, root)?;
            header["view"] = json!("export");
            header["schema"] = json!("okx.research.hypothesis-export/v3");
            header["uncertainty"] = json!({
                "train":root.summary.train.uncertainty,
                "holdout":root.summary.holdout.uncertainty,
            });
            header["version"] = json!(root.study.version);
            header["condition"] = match &root.study.condition {
                HypothesisConditionSpec::Native { graph, .. } => {
                    json!({"kind":"native","composition_version":graph.version})
                }
                HypothesisConditionSpec::Multivariate { study } => json!({
                    "kind":"multivariate","version":study.version,"composition_version":study.graph.version,
                    "joins":study.ports.iter().map(|port| (&port.name, port.join)).collect::<BTreeMap<_,_>>(),
                    "aggregations":multivariate::aggregation_recipe(study)
                }),
            };
            header["operation_revisions"] = json!(root.operation_revisions);
            header["integrity"] = json!({
                "source_checksums_verified":true,"row_checksums_verified":true,
                "operation_revisions_verified":true,"semantic_reexecution_verified":true,
                "inference_reexecuted":true,"holdout_periods_reexecuted":true,"historical_publication_verified":false,
                "statistical_significance_verified":false,
            });
            header["total_observations"] = json!(root.total_rows);
            let total = steps.len();
            (
                steps
                    .into_iter()
                    .skip(offset)
                    .take(limit as usize)
                    .collect(),
                total,
            )
        }
        _ => return Err("HYPOTHESIS_RESULT_VIEW_UNSUPPORTED".into()),
    };
    multivariate::bounded_page(
        header,
        rows,
        total,
        offset,
        job_id,
        root_id,
        leaf_id,
        view,
        signing_key,
    )
}

pub(super) const FAMILY_SCHEMA: &str = "okx.research.hypothesis-family-result/v3";
const FAMILY_INVALID: &str = "HYPOTHESIS_FAMILY_RESULT_INVALID";

pub(super) fn family_capabilities() -> Value {
    json!({
        "action":"hypothesis_family","mcp_tool":"research.hypothesis_family",
        "version":HYPOTHESIS_FAMILY_VERSION,"result_schema":FAMILY_SCHEMA,
        "members":{"min":2,"max":MAX_HYPOTHESIS_FAMILY_MEMBERS},
        "condition":["native","multivariate"],
        "outcome":"one_common_pinned_dataset_and_purged_outcome",
        "products":["spot","linear_swap","linear_futures"],
        "max_bars":MAX_MULTIVARIATE_BARS,
        "validation":"complete_frozen_ordered_roster",
        "holdout_periods":{"optional":true,"min":2,"max":4,"partition":"equal_contiguous_grid",
            "purge":"each_period_tail","purpose":"descriptive_robustness_not_additional_tests"},
        "minimum_effect_bps":{"optional":true,"min":1,"unit":"basis_points_of_contrast_ratio",
            "crossing_probability_max":10000,"purpose":"descriptive_nominal_interval_band"},
        "member_horizon_bars":{"optional":true,"min":1,"max":1000,
            "default":"common_outcome_horizon","holm_scope":"all_frozen_members_and_horizons"},
        "summary_order":"all_cohorts_and_periods_then_observations",
        "result_views":["summary","export"],
        "data_mode":"counterfactual","historical_publication_verified":false,
        "multiple_testing_control":"holm_conditional_asymptotic_complete_family",
        "inference":{"method":FAMILY_INFERENCE_METHOD,"partition":"holdout",
            "null":"observed_case_contrast_equals_zero","alternative":"two_sided",
            "assumptions_verified":false,"confidence_intervals":"marginal_95_not_simultaneous"},
        "statistical_significance_verified":false,"trading_authority":false,
    })
}

/// Admission checks the aggregate native graph and outcome cost before any
/// source read. The existing per-member compiler remains authoritative.
fn compile_family(
    study: &HypothesisFamilySpec,
) -> Result<(CheckedOutcomeFamily, Vec<CheckedCondition>), CompositionAdmissionError> {
    let family = CheckedOutcomeFamily::compile(study.clone())?;
    let mut work = family.estimated_work_units();
    let mut checked = Vec::with_capacity(study.members.len());
    for index in 0..study.members.len() {
        let member = study
            .member_study(index)
            .ok_or("hypothesis_family.members:INVALID_INDEX")?;
        let (condition, _) = compile_typed(&member)?;
        work = work
            .checked_add(condition.estimated_work_units())
            .filter(|&total| total <= MAX_COMPOSITION_WORK_UNITS)
            .ok_or("hypothesis_family:COMBINED_WORK_LIMIT")?;
        checked.push(condition);
    }
    Ok((family, checked))
}

pub(super) fn preflight_family(
    store: &ResearchArtifactStore,
    study: &HypothesisFamilySpec,
) -> Result<(), CompositionAdmissionError> {
    compile_family(study)?;
    for member in &study.members {
        match &member.condition {
            HypothesisConditionSpec::Native { dataset, .. } => {
                graph_sources::verify(store, dataset)?
            }
            HypothesisConditionSpec::Multivariate { study } => {
                multivariate::verify_sources(store, study)?
            }
        }
    }
    graph_sources::verify(store, &study.outcome_dataset).map_err(Into::into)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FamilyMemberArtifact {
    member_id: String,
    result_artifact: ArtifactId,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FamilyRoot {
    kind: String,
    schema: String,
    study: HypothesisFamilySpec,
    members: Vec<FamilyMemberArtifact>,
    inference: FamilyInference,
}

impl FamilyRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        compile_family(&self.study).map_err(String::from)?;
        let horizons = self
            .study
            .members
            .iter()
            .map(|member| {
                usize::from(
                    member
                        .horizon_bars
                        .unwrap_or(self.study.outcome.horizon_bars),
                )
            })
            .collect::<Vec<_>>();
        if self.kind != "hypothesis_family"
            || self.schema != FAMILY_SCHEMA
            || self.members.len() != self.study.members.len()
            || self.inference.marginals.len() != self.members.len()
            || !self.inference.valid_for_horizons(&horizons)
        {
            return Err(FAMILY_INVALID.into());
        }
        let mut artifacts = std::collections::BTreeSet::new();
        for (member, spec) in self.members.iter().zip(&self.study.members) {
            if member.member_id != spec.id || !artifacts.insert(member.result_artifact.as_str()) {
                return Err(FAMILY_INVALID.into());
            }
        }
        Ok(())
    }

    fn load_members(&self, store: &ResearchArtifactStore) -> Result<Vec<HypothesisRoot>, String> {
        self.validate()?;
        let roots = self
            .members
            .iter()
            .enumerate()
            .map(|(index, member)| {
                let root: HypothesisRoot =
                    result::read_bounded_evidence(store, &member.result_artifact)?;
                root.validate()?;
                if Some(&root.study) != self.study.member_study(index).as_ref() {
                    return Err(FAMILY_INVALID.into());
                }
                if self.inference.marginals[index] != root.summary.holdout_inference {
                    return Err(FAMILY_INVALID.into());
                }
                Ok(root)
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(roots)
    }
}

fn execute_family(
    store: &ResearchArtifactStore,
    study: HypothesisFamilySpec,
    mut cancelled: impl FnMut() -> bool,
) -> Result<String, String> {
    let (family, checked) = compile_family(&study).map_err(String::from)?;
    let mut conditions = Vec::with_capacity(checked.len());
    for (index, condition) in checked.into_iter().enumerate() {
        let member = study.member_study(index).ok_or(FAMILY_INVALID)?;
        conditions.push(evaluate_condition(
            store,
            &member,
            condition,
            &mut cancelled,
        )?);
    }
    let (outcome_source, bars) = graph_sources::load(store, &study.outcome_dataset)?;
    let inputs = study
        .members
        .iter()
        .zip(&conditions)
        .map(|(member, condition)| FamilyConditionInput {
            member_id: &member.id,
            conditions: &condition.conditions,
        })
        .collect::<Vec<_>>();
    let computed = family.evaluate(&inputs, &bars, &mut cancelled)?;
    let mut members = Vec::with_capacity(computed.members.len());
    for (index, (member, condition)) in computed.members.into_iter().zip(conditions).enumerate() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let member_study = study.member_study(index).ok_or(FAMILY_INVALID)?;
        let result_artifact = publish_member(
            store,
            member_study,
            Evaluation {
                condition_sources: condition.sources,
                alignment: condition.alignment,
                outcome_source: outcome_source.clone(),
                result: member.result,
            },
            &mut cancelled,
        )?;
        members.push(FamilyMemberArtifact {
            member_id: member.member_id,
            result_artifact: ArtifactId::try_from(result_artifact)
                .map_err(|error| error.to_string())?,
        });
    }
    let root = FamilyRoot {
        kind: "hypothesis_family".into(),
        schema: FAMILY_SCHEMA.into(),
        study,
        members,
        inference: computed.inference,
    };
    root.validate()?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    Ok(store
        .publish_evidence(&root)
        .map_err(|error| error.to_string())?
        .0)
}

impl AnalyticsService {
    pub(super) async fn execute_hypothesis_family(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_hypothesis_family()?;
        let ResearchRequest::HypothesisFamily { study, .. } = request else {
            return Err("HYPOTHESIS_FAMILY_REQUEST_KIND_MISMATCH".into());
        };
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                execute_family(&store, *study, || cancel.load(Ordering::Acquire))
            })
            .await
    }
}

/// All members are represented in one ordered result. Summary pages expose
/// both cohorts and raw observations; export proves every member, not only
/// the member(s) on the current page. No independent significance claim.
#[allow(clippy::too_many_arguments)]
pub(super) fn project_family(
    store: &ResearchArtifactStore,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    expires_at_ms: Option<u64>,
    root: &FamilyRoot,
    cursor: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    let offset = cursor.map_or(0, |token| token.offset);
    if limit == 0 {
        return Err("INVALID_RESULT_LIMIT".into());
    }
    let members = root.load_members(store)?;
    let mut header = json!({
        "schema":FAMILY_SCHEMA,"job_id":job_id,"result_id":root_id,
        "expires_at_ms":expires_at_ms,"family_version":root.study.version,
        "member_count":members.len(),"member_ids":root.study.members.iter().map(|member| &member.id).collect::<Vec<_>>(),
        "outcome":root.study.outcome,"outcome_dataset":root.study.outcome_dataset,
        "member_horizons":root.study.members.iter().map(|member| json!({
            "member_id":member.id,
            "horizon_bars":member.horizon_bars.unwrap_or(root.study.outcome.horizon_bars)
        })).collect::<Vec<_>>(),
        "quality":QUALITY,"statistical_significance_verified":false,
        "multiple_testing_control":if root.inference.performed() {
            "holm_conditional_asymptotic"
        } else {
            "not_performed"
        },
        "inference_method":FAMILY_INFERENCE_METHOD,"inference":root.inference,
        "holdout_period_count":root.study.outcome.holdout_periods.unwrap_or(0),
        "practical_effect":root.study.outcome.minimum_effect_bps.map(|bps| json!({
            "minimum_effect_bps":bps,
            "members":root.members.iter().zip(&root.inference.marginals).map(|(member, marginal)| json!({
                "member_id":member.member_id,"status":marginal.estimate.practical_effect(bps)
            })).collect::<Vec<_>>(),
            "equivalence_test_performed":false,"simultaneous_intervals":false
        })),
        "period_inference":"descriptive_only_pooled_inference_unchanged",
        "inference_assumptions_verified":false,"trading_authority":false,
    });
    let (rows, total) = match view {
        ResearchResultView::Summary => {
            header["view"] = json!("summary");
            let per_member =
                COHORT_ROWS + usize::from(root.study.outcome.holdout_periods.unwrap_or(0));
            let cohort_count = members.len() * per_member;
            let total = cohort_count
                + members
                    .iter()
                    .map(|member| member.total_rows)
                    .sum::<usize>();
            if offset >= total {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            // All comparative cohorts precede observation details, so the
            // user never has to page through one member's history first.
            let mut rows = Vec::new();
            for position in offset..cohort_count.min(offset + limit as usize) {
                let index = position / per_member;
                let member = &members[index];
                let ordinal = position % per_member;
                if ordinal >= COHORT_ROWS {
                    rows.push(
                        json!({"kind":"holdout_period","member_id":root.members[index].member_id,
                        "period":member.summary.holdout_periods[ordinal - COHORT_ROWS]}),
                    );
                    continue;
                }
                let (partition, summary, uncertainty) = match ordinal {
                    0 => (
                        "train",
                        &member.summary.train.all,
                        Some(member.summary.train.uncertainty),
                    ),
                    1 => (
                        "holdout",
                        &member.summary.holdout.all,
                        Some(member.summary.holdout.uncertainty),
                    ),
                    2 => (
                        "train_disjoint_horizons",
                        &member.summary.train.disjoint_horizons,
                        None,
                    ),
                    _ => (
                        "holdout_disjoint_horizons",
                        &member.summary.holdout.disjoint_horizons,
                        None,
                    ),
                };
                rows.push(json!({
                    "kind":"cohort","member_id":root.members[index].member_id,
                    "partition":partition,"summary":summary,"uncertainty":uncertainty,
                    "contrast_unit":member.summary.contrast_unit,
                    "contrast_estimand":member.summary.contrast_estimand,
                }));
            }
            let mut start = cohort_count;
            for (reference, member) in root.members.iter().zip(&members) {
                if rows.len() == limit as usize {
                    break;
                }
                let position = offset + rows.len();
                if position >= start + member.total_rows {
                    start += member.total_rows;
                    continue;
                }
                let row_offset = position.saturating_sub(start);
                let remaining = limit as usize - rows.len();
                let observed: Vec<HypothesisObservation> = result::read_page_window(
                    store,
                    &member.row_pages,
                    member.total_rows,
                    PAGE_CAPACITY,
                    row_offset,
                    remaining as u16,
                    row_offset > 0,
                )?;
                for (index, row) in observed.iter().enumerate() {
                    member.validate_row(row_offset + index, row)?;
                    rows.push(json!({"kind":"observation","member_id":reference.member_id,"observation":row}));
                }
                start += member.total_rows;
            }
            (rows, total)
        }
        ResearchResultView::Export => {
            header["view"] = json!("export");
            header["schema"] = json!("okx.research.hypothesis-family-export/v3");
            let mut rows = Vec::new();
            for (index, (reference, member)) in root.members.iter().zip(&members).enumerate() {
                let replayed = verify_member(store, member)?;
                if replayed.summary.holdout_inference != root.inference.marginals[index] {
                    return Err("HYPOTHESIS_FAMILY_INFERENCE_REEXECUTION_MISMATCH".into());
                }
                rows.push(json!({
                    "kind":"member","member_id":reference.member_id,
                    "horizon_bars":member.study.outcome.horizon_bars,
                    "result_artifact":reference.result_artifact,
                    "operation_revisions":member.operation_revisions,
                    "train_uncertainty":member.summary.train.uncertainty,
                    "holdout_uncertainty":member.summary.holdout.uncertainty,
                    "contrast_unit":member.summary.contrast_unit,
                    "contrast_estimand":member.summary.contrast_estimand,
                }));
                rows.push(json!({
                    "kind":"outcome_source","member_id":reference.member_id,
                    "source":member.outcome_source,
                }));
                for (name, source) in &member.condition_sources {
                    rows.push(json!({
                        "kind":"condition_source","member_id":reference.member_id,
                        "port":name,"source":source,"alignment":member.alignment.get(name),
                    }));
                }
                if let HypothesisConditionSpec::Multivariate { study } = &member.study.condition {
                    for port in &study.ports {
                        rows.push(json!({
                            "kind":"multivariate_port","member_id":reference.member_id,
                            "port":port.name,"join":port.join,"aggregation":port.aggregation,
                        }));
                    }
                }
                rows.extend(member.summary.holdout_periods.iter().map(|period| {
                    json!({"kind":"holdout_period","member_id":reference.member_id,"period":period})
                }));
                rows.extend(recipe(&member.study)?.into_iter().map(|step| {
                    json!({
                        "kind":"recipe_step","member_id":reference.member_id,"recipe":step
                    })
                }));
            }
            let total = rows.len();
            if offset >= total {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            header["integrity"] = json!({
                "all_members_reexecuted":true,"source_checksums_verified":true,
                "row_checksums_verified":true,"operation_revisions_verified":true,
                "inference_reexecuted":true,"holdout_periods_reexecuted":true,
                "semantic_reexecution_verified":true,"historical_publication_verified":false,
                "statistical_significance_verified":false,
            });
            (
                rows.into_iter().skip(offset).take(limit as usize).collect(),
                total,
            )
        }
        _ => return Err("HYPOTHESIS_FAMILY_RESULT_VIEW_UNSUPPORTED".into()),
    };
    multivariate::bounded_page(
        header,
        rows,
        total,
        offset,
        job_id,
        root_id,
        leaf_id,
        view,
        signing_key,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::independent_source::test_support::RecordedGet;

    #[tokio::test]
    async fn numeric_predictor_job_paginates_replays_and_keeps_source_artifacts() {
        let transport = RecordedGet::new(vec![]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let prices = (0..100)
            .map(|index| 100.0 + f64::from(index))
            .collect::<Vec<_>>();
        let bars = super::super::joint_graph_tests::candles(&prices, 60_000);
        let source =
            super::super::joint_graph_tests::publish(&service, "BTC-USDT", 60_000, &bars).0;
        let target =
            super::super::joint_graph_tests::publish(&service, "ETH-USDT", 60_000, &bars).0;
        let graph = json!({"version":"okx.market.composition/v1",
            "steps":[{"id":"ret","op":"returns_series","input":"close"}],"result_steps":["ret"]});
        let mut wire = json!({"action":"hypothesis_study","idempotency_key":"numeric-native-fixture",
            "data_mode":"counterfactual","study":{"version":NUMERIC_HYPOTHESIS_VERSION,
                "condition":{"kind":"native","dataset":source,"graph":graph},
                "outcome_dataset":target,"outcome":{"version":"okx.research.hypothesis-outcome/v1",
                    "horizon_bars":1,"train_end_closed_ms":3000000,"holdout_periods":2,
                    "outcome":{"kind":"terminal_return"}}}});
        for kind in ["native", "multivariate"] {
            if kind == "multivariate" {
                wire["idempotency_key"] = json!("numeric-multi-fixture");
                wire["study"]["condition"] = json!({"kind":"multivariate","study":{
                    "version":MULTIVARIATE_STUDY_VERSION,"decision_timeframe_ms":60000,
                    "decision_start_ms":0,"decision_end_ms":6000000,
                    "ports":[{"name":"btc","dataset":source,"graph":graph,"join":{"kind":"exact_closed"}},
                        {"name":"eth","dataset":target,"graph":graph,"join":{"kind":"exact_closed"}}],
                    "graph":{"version":"okx.market.composition/v1",
                        "steps":[{"id":"sum","op":"add_series","input":"btc","other":"eth"}],"result_steps":["sum"]}}});
            }
            let decoded: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
            assert!(decoded.valid());
            let (job, artifact) =
                super::super::joint_graph_tests::completed(&service, decoded.clone()).await;
            let mut cursor = None;
            let mut count = 0;
            loop {
                let page = service
                    .research(ResearchRequest::Result {
                        job_id: job.clone(),
                        cursor,
                        limit: 50,
                        view: ResearchResultView::Summary,
                    })
                    .await
                    .unwrap();
                assert_eq!(page["schema"], numeric::SCHEMA);
                assert_eq!(page["predictor_unit"], "ratio");
                assert_eq!(page["fit_status"], "available");
                assert_eq!(page["total_rows"], 104);
                count += page["returned_rows"].as_u64().unwrap();
                cursor = page["next_cursor"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(count, 104);
            let export = service
                .research(ResearchRequest::Result {
                    job_id: job,
                    cursor: None,
                    limit: 1,
                    view: ResearchResultView::Export,
                })
                .await
                .unwrap();
            assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
            let mut referenced = std::collections::BTreeSet::new();
            service.artifact_graph(&artifact, &mut referenced).unwrap();
            assert!(referenced.contains(&source.artifact_id));
            assert!(referenced.contains(&target.artifact_id));
            let manifest: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
            let mut forged = manifest.clone();
            forged["summary"]["train"]["eligible"] = json!(999);
            let invalid: numeric::NumericRoot = serde_json::from_value(forged).unwrap();
            assert!(invalid.validate().is_err());

            let mut forged = manifest.clone();
            let slope = forged["summary"]["fit"]["slope"].as_f64().unwrap();
            forged["summary"]["fit"]["slope"] = json!(slope + 1.0);
            let invalid: numeric::NumericRoot = serde_json::from_value(forged).unwrap();
            invalid.validate().unwrap();
            assert_eq!(
                numeric::verify(&service.artifacts, &invalid).unwrap_err(),
                "HYPOTHESIS_NUMERIC_REEXECUTION_MISMATCH"
            );

            let mut forged = manifest;
            let page_id = forged["row_pages"][0].as_str().unwrap();
            let mut page: Value = service.artifacts.read_evidence_json(page_id).unwrap();
            page[0]["predictor"] = json!(123.0);
            forged["row_pages"][0] = json!(service.artifacts.publish_evidence(&page).unwrap().0);
            let invalid: numeric::NumericRoot = serde_json::from_value(forged).unwrap();
            assert_eq!(
                numeric::verify(&service.artifacts, &invalid).unwrap_err(),
                "HYPOTHESIS_NUMERIC_REEXECUTION_MISMATCH"
            );
            let (_, repeated) = super::super::joint_graph_tests::completed(&service, decoded).await;
            assert_eq!(artifact, repeated);
        }
        // A numeric study must not treat a Boolean condition as a number.
        // Type admission precedes source verification (even an absent SHA).
        let mut bad_unit = wire.clone();
        bad_unit["study"]["condition"] = json!({
            "kind":"native","dataset":source,
            "graph":{"version":"okx.market.composition/v1",
                "steps":[{"id":"ret","op":"returns_series","input":"close"},
                    {"id":"event","op":"greater_than","input":"ret","threshold":0.0}],
                "result_steps":["event"]}
        });
        bad_unit["study"]["condition"]["dataset"]["artifact_id"] =
            json!(format!("sha256:{}", "a".repeat(64)));
        let study: HypothesisStudySpec = serde_json::from_value(bad_unit["study"].clone()).unwrap();
        let error = preflight(&service.artifacts, &study).unwrap_err();
        let diagnostic = error.diagnostic().unwrap();
        assert_eq!(
            diagnostic.location,
            okx_strategy_core::query_plan::CompositionLocation::Result { index: 0 }
        );
        assert_eq!(
            diagnostic.reason,
            okx_strategy_core::query_plan::CompositionFailureReason::UnitMismatch {
                expected_rule: SeriesUnitRule::CausalNumeric,
                same_as: None,
                actual_unit: Unit::Boolean,
            }
        );
        // A numeric projection must also be refused by the event estimand,
        // with the same typed field and the actual numeric unit.
        for kind in ["native", "multivariate"] {
            let mut bad_event = wire.clone();
            bad_event["study"]["version"] = json!(HYPOTHESIS_STUDY_VERSION);
            if kind == "native" {
                bad_event["study"]["condition"] = json!({
                    "kind":"native","dataset":source,"graph":graph
                });
            }
            let event: HypothesisStudySpec =
                serde_json::from_value(bad_event["study"].clone()).unwrap();
            let error = preflight(&service.artifacts, &event).unwrap_err();
            assert_eq!(
                error.diagnostic().unwrap().reason,
                okx_strategy_core::query_plan::CompositionFailureReason::UnitMismatch {
                    expected_rule: SeriesUnitRule::BooleanOrEvent,
                    same_as: None,
                    actual_unit: Unit::Ratio,
                }
            );
        }
        let mut bad_numeric = wire.clone();
        bad_numeric["study"]["condition"]["study"]["graph"] = json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"event","op":"greater_than","input":"btc","threshold":0.0}],
            "result_steps":["event"]
        });
        // Keep both declared ports reachable in the tested multivariate graph.
        bad_numeric["study"]["condition"]["study"]["graph"]["steps"] = json!([
            {"id":"sum","op":"add_series","input":"btc","other":"eth"},
            {"id":"event","op":"greater_than","input":"sum","threshold":0.0}
        ]);
        let study: HypothesisStudySpec =
            serde_json::from_value(bad_numeric["study"].clone()).unwrap();
        assert_eq!(
            preflight(&service.artifacts, &study)
                .unwrap_err()
                .diagnostic()
                .unwrap()
                .reason,
            diagnostic.reason
        );
        let mut bad = wire;
        bad["study"]["outcome"]["minimum_effect_bps"] = json!(1);
        let decoded: ResearchRequest = serde_json::from_value(bad).unwrap();
        assert!(!decoded.valid());
        assert!(transport.routes.lock().unwrap().is_empty());
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn frozen_family_job_paginates_and_replays_every_member() {
        let transport = RecordedGet::new(vec![]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let prices = (0..60)
            .map(|index| 100.0 + f64::from(index))
            .collect::<Vec<_>>();
        let bars = super::super::joint_graph_tests::candles(&prices, 60_000);
        let source =
            super::super::joint_graph_tests::publish(&service, "BTC-USDT", 60_000, &bars).0;
        let target =
            super::super::joint_graph_tests::publish(&service, "ETH-USDT", 60_000, &bars).0;
        let graph = |threshold: f64| {
            json!({
                "version":"okx.market.composition/v1",
                "steps":[{"id":"ret","op":"returns_series","input":"close"},
                    {"id":"event","op":"greater_than","input":"ret","threshold":threshold}],
                "result_steps":["event"]
            })
        };
        let request = json!({
            "action":"hypothesis_family","idempotency_key":"hypothesis-family-fixture",
            "data_mode":"counterfactual",
            "study":{"version":HYPOTHESIS_FAMILY_VERSION,
                "members":[
                    {"id":"up","condition":{"kind":"native","dataset":source,"graph":graph(0.0)}},
                    {"id":"rare","condition":{"kind":"native","dataset":source,"graph":graph(0.5)}}
                ],
                "outcome_dataset":target,
                "outcome":{"version":"okx.research.hypothesis-outcome/v1","horizon_bars":2,
                    "train_end_closed_ms":1800000,"outcome":{"kind":"terminal_return"}}}
        });
        let decoded: ResearchRequest = serde_json::from_value(request.clone()).unwrap();
        assert!(decoded.valid());
        let (job, artifact) =
            super::super::joint_graph_tests::completed(&service, decoded.clone()).await;
        let mut cursor = None;
        let mut count = 0;
        let mut members = std::collections::BTreeMap::new();
        loop {
            let page = service
                .research(ResearchRequest::Result {
                    job_id: job.clone(),
                    cursor,
                    limit: 50,
                    view: ResearchResultView::Summary,
                })
                .await
                .unwrap();
            assert_eq!(page["member_ids"], json!(["up", "rare"]));
            assert_eq!(page["total_rows"], 128);
            for row in page["rows"].as_array().unwrap() {
                let id = row["member_id"].as_str().unwrap();
                if count < 8 {
                    assert_eq!(row["kind"], "cohort");
                    assert_eq!(id, if count < 4 { "up" } else { "rare" });
                } else {
                    assert_eq!(row["kind"], "observation");
                }
                *members.entry(id.to_owned()).or_insert(0) += 1;
                count += 1;
            }
            cursor = page["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(count, 128);
        assert_eq!(members["up"], 64);
        assert_eq!(members["rare"], 64);
        let export = service
            .research(ResearchRequest::Result {
                job_id: job,
                cursor: None,
                limit: 1,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(export["integrity"]["all_members_reexecuted"], true);
        assert_eq!(export["multiple_testing_control"], "not_performed");
        assert_eq!(export["inference"]["adjustment"]["status"], "unavailable");
        assert_eq!(
            export["inference"]["marginals"].as_array().unwrap().len(),
            2
        );
        assert_eq!(export["integrity"]["inference_reexecuted"], true);
        assert_eq!(export["total_rows"], 10);
        let mut referenced = std::collections::BTreeSet::new();
        service.artifact_graph(&artifact, &mut referenced).unwrap();
        assert!(referenced.contains(&source.artifact_id));
        assert!(referenced.contains(&target.artifact_id));
        let manifest: FamilyRoot = service.artifacts.read_evidence_json(&artifact).unwrap();
        for member in &manifest.members {
            assert!(referenced.contains(member.result_artifact.as_str()));
        }
        let (_, repeated) = super::super::joint_graph_tests::completed(&service, decoded).await;
        assert_eq!(artifact, repeated);

        // A maximum-width mixed family uses the same durable owner and must
        // expose every member and source even when estimates are unavailable.
        let mut mixed = request.clone();
        mixed["idempotency_key"] = json!("hypothesis-family-eight");
        let mut roster = (0..MAX_HYPOTHESIS_FAMILY_MEMBERS - 1)
            .map(|index| {
                json!({"id":format!("native_{index}"),"condition":{
                    "kind":"native","dataset":source,"graph":graph(index as f64 * 0.01)
                }})
            })
            .collect::<Vec<_>>();
        roster.push(json!({"id":"joint","condition":{"kind":"multivariate","study":{
            "version":MULTIVARIATE_STUDY_VERSION,"decision_timeframe_ms":60000,
            "decision_start_ms":0,"decision_end_ms":3600000,
            "ports":[{"name":"btc","dataset":source,"graph":graph(0.0),"join":{"kind":"exact_closed"}},
                {"name":"eth","dataset":target,"graph":graph(0.0),"join":{"kind":"exact_closed"}}],
            "graph":{"version":"okx.market.composition/v1",
                "steps":[{"id":"event","op":"and","input":"btc","other":"eth"}],"result_steps":["event"]}
        }}}));
        mixed["study"]["members"] = json!(roster);
        let decoded: ResearchRequest = serde_json::from_value(mixed.clone()).unwrap();
        assert!(decoded.valid());
        let (mixed_job, mixed_artifact) =
            super::super::joint_graph_tests::completed(&service, decoded).await;
        let mut token = None;
        let mut member_ids = std::collections::BTreeSet::new();
        let mut joint_sources = std::collections::BTreeSet::new();
        loop {
            let page = service
                .research(ResearchRequest::Result {
                    job_id: mixed_job.clone(),
                    cursor: token,
                    limit: 50,
                    view: ResearchResultView::Export,
                })
                .await
                .unwrap();
            assert_eq!(page["member_count"], MAX_HYPOTHESIS_FAMILY_MEMBERS);
            assert_eq!(page["integrity"]["all_members_reexecuted"], true);
            for row in page["rows"].as_array().unwrap() {
                if row["kind"] == "member" {
                    assert!(member_ids.insert(row["member_id"].as_str().unwrap().to_owned()));
                }
                if row["kind"] == "condition_source" && row["member_id"] == "joint" {
                    joint_sources.insert(row["port"].as_str().unwrap().to_owned());
                }
            }
            token = page["next_cursor"].as_str().map(str::to_owned);
            if token.is_none() {
                break;
            }
        }
        assert_eq!(member_ids.len(), MAX_HYPOTHESIS_FAMILY_MEMBERS);
        assert!(member_ids.contains("joint"));
        assert_eq!(
            joint_sources,
            ["btc".to_owned(), "eth".to_owned()].into_iter().collect()
        );
        let mut forged: FamilyRoot = service
            .artifacts
            .read_evidence_json(&mixed_artifact)
            .unwrap();
        forged.members.swap(0, 1);
        assert_eq!(forged.validate().unwrap_err(), FAMILY_INVALID);
        let extra = mixed["study"]["members"][0].clone();
        mixed["study"]["members"]
            .as_array_mut()
            .unwrap()
            .push(extra);
        let invalid: ResearchRequest = serde_json::from_value(mixed).unwrap();
        assert!(!invalid.valid());

        let mut invalid = request;
        invalid["idempotency_key"] = json!("hypothesis-family-invalid");
        invalid["study"]["members"][1]["condition"]["graph"]["steps"][1]["input"] = json!("absent");
        let invalid: ResearchRequest = serde_json::from_value(invalid).unwrap();
        assert!(service.research(invalid).await.is_err());
        assert!(transport.routes.lock().unwrap().is_empty());
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn eligible_frozen_family_publishes_and_replays_conditional_holm() {
        let transport = RecordedGet::new(vec![]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let prices = (0..2048)
            .map(|i| 100.0 + f64::from((i * 17) % 103) * 0.1)
            .collect::<Vec<_>>();
        let bars = super::super::joint_graph_tests::candles(&prices, 60_000);
        let source =
            super::super::joint_graph_tests::publish(&service, "BTC-USDT", 60_000, &bars).0;
        let target =
            super::super::joint_graph_tests::publish(&service, "ETH-USDT", 60_000, &bars).0;
        let graph = |threshold: f64| {
            json!({
                "version":"okx.market.composition/v1",
                "steps":[{"id":"ret","op":"returns_series","input":"close"},
                    {"id":"event","op":"greater_than","input":"ret","threshold":threshold}],
                "result_steps":["event"]
            })
        };
        let request: ResearchRequest = serde_json::from_value(json!({
            "action":"hypothesis_family","idempotency_key":"hypothesis-family-holm",
            "data_mode":"counterfactual",
            "study":{"version":HYPOTHESIS_FAMILY_VERSION,
                "members":[
                    {"id":"up","condition":{"kind":"native","dataset":source,"graph":graph(0.0)}},
                    {"id":"larger","condition":{"kind":"native","dataset":source,"graph":graph(0.016)},
                        "horizon_bars":4}
                ],
                "outcome_dataset":target,
                "outcome":{"version":"okx.research.hypothesis-outcome/v1","horizon_bars":2,
                    "train_end_closed_ms":61440000,"outcome":{"kind":"terminal_return"},
                    "holdout_periods":4,"minimum_effect_bps":25}}
        }))
        .unwrap();
        let ResearchRequest::HypothesisFamily { study, .. } = &request else {
            unreachable!()
        };
        let single = ResearchRequest::HypothesisStudy {
            idempotency_key: "hypothesis-single-parity".into(),
            study: Box::new(study.member_study(0).unwrap()),
            data_mode: okx_research_protocol::analytics::ResearchDataMode::Counterfactual,
        };
        let (single_job, single_artifact) =
            super::super::joint_graph_tests::completed(&service, single).await;
        let (job, artifact) = super::super::joint_graph_tests::completed(&service, request).await;
        for view in [ResearchResultView::Summary, ResearchResultView::Export] {
            let page = service
                .research(ResearchRequest::Result {
                    job_id: job.clone(),
                    cursor: None,
                    limit: 1,
                    view,
                })
                .await
                .unwrap();
            assert_eq!(page["member_ids"], json!(["up", "larger"]));
            assert_eq!(
                page["member_horizons"],
                json!([{"member_id":"up","horizon_bars":2},{"member_id":"larger","horizon_bars":4}])
            );
            assert_eq!(
                page["multiple_testing_control"],
                "holm_conditional_asymptotic"
            );
            assert_eq!(page["statistical_significance_verified"], false);
            assert_eq!(page["inference_assumptions_verified"], false);
            assert_eq!(page["inference"]["adjustment"]["status"], "holm");
            let adjusted = page["inference"]["adjustment"]["adjusted_p_values"]
                .as_array()
                .unwrap();
            assert_eq!(adjusted.len(), 2);
            for (index, value) in adjusted.iter().enumerate() {
                let p = page["inference"]["marginals"][index]["estimate"]["p_value"]
                    .as_f64()
                    .unwrap();
                assert!(value.as_f64().unwrap() >= p);
            }
            if view == ResearchResultView::Export {
                assert_eq!(page["integrity"]["inference_reexecuted"], true);
            }
        }
        let stored: FamilyRoot = service.artifacts.read_evidence_json(&artifact).unwrap();
        let single_root: HypothesisRoot = service
            .artifacts
            .read_evidence_json(&single_artifact)
            .unwrap();
        assert_eq!(
            single_root.summary.holdout_inference,
            stored.inference.marginals[0]
        );
        assert_eq!(single_root.summary.holdout_periods.len(), 4);
        let member_roots = stored.load_members(&service.artifacts).unwrap();
        assert_eq!(single_root.summary, member_roots[0].summary);
        assert_eq!(member_roots[1].summary.spec.horizon_bars, 4);
        assert_eq!(member_roots[1].summary.purged_decisions, 4);
        assert_eq!(
            member_roots[1].summary.holdout_periods[0].purged_tail_decisions,
            4
        );
        let single_export = service
            .research(ResearchRequest::Result {
                job_id: single_job.clone(),
                cursor: None,
                limit: 1,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(single_export["inference_method"], MARGINAL_INFERENCE_METHOD);
        assert_eq!(
            single_export["inference"]["estimate"]["status"],
            "conditional_asymptotic"
        );
        assert_eq!(single_export["integrity"]["inference_reexecuted"], true);
        assert_eq!(single_export["practical_effect"]["minimum_effect_bps"], 25);
        assert_eq!(
            single_export["practical_effect"]["equivalence_test_performed"],
            false
        );
        assert_eq!(
            single_export["practical_effect"]["status"],
            json!(stored.inference.marginals[0].estimate.practical_effect(25))
        );
        assert_eq!(
            single_export["integrity"]["holdout_periods_reexecuted"],
            true
        );
        for (job_id, expected) in [(job, 8), (single_job, 4)] {
            let mut cursor = None;
            let mut count = 0;
            loop {
                let page = service
                    .research(ResearchRequest::Result {
                        job_id: job_id.clone(),
                        cursor,
                        limit: 2,
                        view: ResearchResultView::Export,
                    })
                    .await
                    .unwrap();
                count += page["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| row["kind"] == "holdout_period")
                    .count();
                cursor = page["next_cursor"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(count, expected);
        }
        let mut wrong_period = serde_json::to_value(&single_root).unwrap();
        wrong_period["summary"]["holdout_periods"][0]["end_ms"] = json!(1);
        let invalid: HypothesisRoot = serde_json::from_value(wrong_period).unwrap();
        assert_eq!(invalid.validate().unwrap_err(), INVALID);
        let mut old = serde_json::to_value(&single_root).unwrap();
        old["schema"] = json!("okx.research.hypothesis-result/v2");
        let old_id = service.artifacts.publish_evidence(&old).unwrap().0;
        assert_eq!(
            result::read_result_document(&service.artifacts, &old_id)
                .err()
                .unwrap(),
            "HYPOTHESIS_RESULT_VERSION_UNSUPPORTED"
        );
        let mut reachable = std::collections::BTreeSet::new();
        service.artifact_graph(&old_id, &mut reachable).unwrap();
        assert!(reachable.contains(&source.artifact_id));
        let mut forged = serde_json::to_value(stored).unwrap();
        forged["inference"]["adjustment"]["adjusted_p_values"][0] = json!(-1.0);
        let invalid: FamilyRoot = serde_json::from_value(forged).unwrap();
        assert_eq!(invalid.validate().unwrap_err(), FAMILY_INVALID);
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn independent_pinned_outcome_and_condition_use_durable_job_and_replay() {
        let transport = RecordedGet::new(vec![]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let prices = (0..60).map(|i| 100.0 + f64::from(i)).collect::<Vec<_>>();
        let bars = super::super::joint_graph_tests::candles(&prices, 60_000);
        let source =
            super::super::joint_graph_tests::publish(&service, "BTC-USDT", 60_000, &bars).0;
        let target =
            super::super::joint_graph_tests::publish(&service, "ETH-USDT", 60_000, &bars).0;
        let graph = json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"ret","op":"returns_series","input":"close"},
                {"id":"event","op":"greater_than","input":"ret","threshold":0.0}],
            "result_steps":["event"]
        });
        let mut request = json!({
            "action":"hypothesis_study","idempotency_key":"hypothesis-native-fixture",
            "data_mode":"counterfactual",
            "study":{"version":HYPOTHESIS_STUDY_VERSION,
                "condition":{"kind":"native","dataset":source,"graph":graph},
                "outcome_dataset":target,
                "outcome":{"version":"okx.research.hypothesis-outcome/v1","horizon_bars":2,
                    "train_end_closed_ms":1800000,"outcome":{"kind":"terminal_return"}}}
        });
        for kind in ["native", "multivariate"] {
            if kind == "multivariate" {
                request["idempotency_key"] = json!("hypothesis-multi-fixture");
                request["study"]["condition"] = json!({"kind":"multivariate","study":{
                    "version":MULTIVARIATE_STUDY_VERSION,"decision_timeframe_ms":60000,
                    "decision_start_ms":0,"decision_end_ms":3600000,
                    "ports":[{"name":"btc","dataset":source,"graph":graph,"join":{"kind":"exact_closed"}},
                        {"name":"eth","dataset":target,"graph":graph,"join":{"kind":"exact_closed"}}],
                    "graph":{"version":"okx.market.composition/v1",
                        "steps":[{"id":"event","op":"and","input":"btc","other":"eth"}],"result_steps":["event"]}
                }});
            }
            let decoded: ResearchRequest = serde_json::from_value(request.clone()).unwrap();
            assert!(decoded.valid());
            let (job, artifact) =
                super::super::joint_graph_tests::completed(&service, decoded.clone()).await;
            let first = service
                .research(ResearchRequest::Result {
                    job_id: job.clone(),
                    cursor: None,
                    limit: 1,
                    view: ResearchResultView::Summary,
                })
                .await
                .unwrap();
            assert_eq!(first["total_rows"], 64);
            assert_eq!(first["contrast_unit"], "ratio");
            assert_eq!(first["contrast_estimand"], "mean_outcome_difference");
            assert_eq!(first["rows"][0]["summary"]["decisions"], 28);
            let uncertainty = &first["rows"][0]["uncertainty"];
            assert_eq!(uncertainty["decisions"], 28);
            assert_eq!(uncertainty["lags"][0]["lag_bars"], 2);
            assert_eq!(uncertainty["lags"][1]["lag_bars"], 4);
            assert_eq!(uncertainty["lags"][2]["lag_bars"], 8);
            assert_eq!(
                uncertainty["lags"][0]["estimate"]["status"],
                "insufficient_sample"
            );
            assert_eq!(first["purged_decisions"], 2);
            let mut count = 1;
            let mut cursor = first["next_cursor"].as_str().map(str::to_owned);
            let mut saw_oracle = false;
            while let Some(token) = cursor {
                let page = service
                    .research(ResearchRequest::Result {
                        job_id: job.clone(),
                        cursor: Some(token),
                        limit: 50,
                        view: ResearchResultView::Summary,
                    })
                    .await
                    .unwrap();
                for row in page["rows"].as_array().unwrap() {
                    if row["observation"]["decision_closed_ms"] == 120000 {
                        let value = row["observation"]["outcome"]["value"].as_f64().unwrap();
                        assert!((value - (103.0 / 101.0 - 1.0)).abs() < 1e-12);
                        saw_oracle = true;
                    }
                }
                count += page["returned_rows"].as_u64().unwrap();
                cursor = page["next_cursor"].as_str().map(str::to_owned);
            }
            assert_eq!(count, 64);
            assert!(saw_oracle);
            let export = service
                .research(ResearchRequest::Result {
                    job_id: job,
                    cursor: None,
                    limit: 1,
                    view: ResearchResultView::Export,
                })
                .await
                .unwrap();
            assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
            assert_eq!(export["uncertainty"]["train"], *uncertainty);
            assert_eq!(export["multiple_testing_control"], "not_performed");
            assert!(export["next_cursor"].is_string());
            let mut referenced = std::collections::BTreeSet::new();
            service.artifact_graph(&artifact, &mut referenced).unwrap();
            assert!(referenced.contains(&source.artifact_id));
            assert!(referenced.contains(&target.artifact_id));

            // Historical evidence must remain SHA-readable for retention,
            // but must not be reinterpreted as a v2 statistical result.
            let mut old: Value = service.artifacts.read_evidence_json(&artifact).unwrap();
            assert_eq!(old["kind"], "hypothesis_study");
            old["schema"] = json!("okx.research.hypothesis-result/v1");
            old["code_version"] = json!("hypothesis/1.purged-conditional-outcomes-hac");
            let summary = old["summary"].as_object_mut().unwrap();
            summary.remove("contrast_unit");
            summary.remove("contrast_estimand");
            for partition in ["train", "holdout"] {
                let previous = summary[partition]["uncertainty"]["lags"][0]["estimate"].clone();
                assert_eq!(previous["status"], "insufficient_sample");
                summary.get_mut(partition).unwrap()["uncertainty"] = previous;
            }
            let old_id = service.artifacts.publish_evidence(&old).unwrap().0;
            assert_eq!(
                result::read_result_document(&service.artifacts, &old_id)
                    .err()
                    .unwrap(),
                "HYPOTHESIS_RESULT_VERSION_UNSUPPORTED"
            );
            let mut retained = std::collections::BTreeSet::new();
            service.artifact_graph(&old_id, &mut retained).unwrap();
            assert!(retained.contains(&old_id));
            assert!(retained.contains(&source.artifact_id));
            assert!(retained.contains(&target.artifact_id));
            for page in old["row_pages"].as_array().unwrap() {
                assert!(retained.contains(page.as_str().unwrap()));
            }
            let (_, repeated) = super::super::joint_graph_tests::completed(&service, decoded).await;
            assert_eq!(artifact, repeated);
        }
        assert!(transport.routes.lock().unwrap().is_empty());
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}
