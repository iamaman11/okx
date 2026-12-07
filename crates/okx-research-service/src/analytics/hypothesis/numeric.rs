//! Numeric estimand, same hypothesis job, pinned sources and result owner.
use super::*;
use okx_strategy_core::{
    event_study::CheckedCausalColumn,
    hypothesis::{
        MIN_NUMERIC_TRAIN_PAIRS, NumericAssociation, NumericFitStatus, NumericHypothesisResult,
        NumericHypothesisSummary, NumericObservation, NumericScore,
        validate_numeric_predictor_unit,
    },
};

pub(in crate::analytics) const SCHEMA: &str = "okx.research.numeric-hypothesis-result/v1";
const CODE_VERSION: &str = "numeric-hypothesis/1.purged-train-only-ols";
const INVALID: &str = "HYPOTHESIS_NUMERIC_RESULT_INVALID";

enum Predictor {
    Native(CheckedCausalColumn),
    Multivariate(CheckedMultivariate),
}

pub(super) struct CheckedNumeric {
    predictor: Predictor,
    unit: Unit,
    outcome: CheckedOutcomeStudy,
}

pub(super) fn compile(
    study: &HypothesisStudySpec,
) -> Result<CheckedNumeric, CompositionAdmissionError> {
    study.validate()?;
    if !study.is_numeric() {
        return Err("hypothesis.numeric:VERSION_REQUIRED".into());
    }
    let range = range(&study.outcome_dataset)?;
    let outcome = CheckedOutcomeStudy::compile(study.outcome.clone(), range)?;
    let (predictor, unit, work) = match &study.condition {
        HypothesisConditionSpec::Native { graph, .. } => {
            let checked = CheckedCausalColumn::compile_typed(graph, range)?;
            let unit = checked.unit();
            let work = checked.estimated_work_units();
            (Predictor::Native(checked), unit, work)
        }
        HypothesisConditionSpec::Multivariate { study } => {
            let checked = multivariate::compile_typed(study)?;
            if checked.output_units().len() != 1 {
                return Err("hypothesis.numeric:SINGLE_PREDICTOR_REQUIRED".into());
            }
            let unit = *checked
                .output_units()
                .values()
                .next()
                .ok_or("hypothesis.numeric:SINGLE_PREDICTOR_REQUIRED")?;
            let work = checked.estimated_work_units();
            (Predictor::Multivariate(checked), unit, work)
        }
    };
    validate_numeric_predictor_unit(unit)?;
    if work
        .checked_add(outcome.estimated_work_units())
        .is_none_or(|total| total > MAX_COMPOSITION_WORK_UNITS)
    {
        return Err("hypothesis:COMBINED_WORK_LIMIT".into());
    }
    Ok(CheckedNumeric {
        predictor,
        unit,
        outcome,
    })
}

struct Evaluation {
    condition_sources: BTreeMap<String, GraphSourceEvidence>,
    alignment: BTreeMap<String, ClosedJoinCoverage>,
    outcome_source: GraphSourceEvidence,
    result: NumericHypothesisResult,
}

fn evaluate(
    store: &ResearchArtifactStore,
    study: &HypothesisStudySpec,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Evaluation, String> {
    let checked = compile(study).map_err(String::from)?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let (predictors, condition_sources, alignment) = match (&study.condition, checked.predictor) {
        (HypothesisConditionSpec::Native { dataset, .. }, Predictor::Native(column)) => {
            let (source, bars) = graph_sources::load(store, dataset)?;
            (
                column.evaluate(&bars, &mut cancelled)?,
                BTreeMap::from([("native".into(), source)]),
                BTreeMap::new(),
            )
        }
        (HypothesisConditionSpec::Multivariate { study }, Predictor::Multivariate(graph)) => {
            let evaluated = multivariate::evaluate_checked(store, study, graph, &mut cancelled)?;
            let step = &study.graph.result_steps[0];
            let predictors = evaluated.rows.iter().map(|row| row.outputs[step]).collect();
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
            (predictors, sources, alignment)
        }
        _ => return Err(INVALID.into()),
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let (outcome_source, bars) = graph_sources::load(store, &study.outcome_dataset)?;
    let result = checked
        .outcome
        .evaluate_numeric(checked.unit, &predictors, &bars, cancelled)?;
    Ok(Evaluation {
        condition_sources,
        alignment,
        outcome_source,
        result,
    })
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::analytics) struct NumericRoot {
    kind: String,
    schema: String,
    code_version: String,
    operation_revisions: CompositionRevisions,
    quality: String,
    study: HypothesisStudySpec,
    condition_sources: BTreeMap<String, GraphSourceEvidence>,
    alignment: BTreeMap<String, ClosedJoinCoverage>,
    outcome_source: GraphSourceEvidence,
    summary: NumericHypothesisSummary,
    row_pages: Vec<ArtifactId>,
    total_rows: usize,
}

fn valid_association(association: &NumericAssociation, eligible: usize) -> bool {
    association.eligible == eligible
        && association
            .paired
            .checked_add(association.missing_predictor)
            .and_then(|n| n.checked_add(association.missing_outcome))
            .and_then(|n| n.checked_add(association.missing_both))
            == Some(eligible)
        && association
            .pearson
            .is_none_or(|r| association.paired >= 3 && r.is_finite() && r.abs() <= 1.0)
}

fn valid_score(score: &NumericScore, paired: usize, fitted: bool) -> bool {
    if !fitted || paired == 0 {
        return score.paired == 0
            && score.model_rmse.is_none()
            && score.train_mean_rmse.is_none()
            && score.r_squared_vs_train_mean.is_none();
    }
    score.paired == paired
        && score.model_rmse.is_some_and(|v| v.is_finite() && v >= 0.0)
        && score
            .train_mean_rmse
            .is_some_and(|v| v.is_finite() && v >= 0.0)
        && if score.train_mean_rmse == Some(0.0) {
            score.r_squared_vs_train_mean.is_none()
        } else {
            score
                .r_squared_vs_train_mean
                .is_some_and(|v| v.is_finite() && v <= 1.0)
        }
}

impl NumericRoot {
    pub(in crate::analytics) fn validate(&self) -> Result<(), String> {
        let checked = compile(&self.study).map_err(String::from)?;
        let range = range(&self.study.outcome_dataset)?;
        let horizon = usize::from(self.study.outcome.horizon_bars);
        let split = ((self.study.outcome.train_end_closed_ms - range.start_ms) / range.timeframe_ms)
            as usize;
        let windows =
            self.study
                .outcome
                .holdout_windows(range.start_ms, range.end_ms, range.timeframe_ms)?;
        let summary = &self.summary;
        let fitted = summary.fit.is_some();
        let crossing = matches!(
            self.study.outcome.outcome,
            okx_strategy_core::hypothesis::FutureOutcome::FirstLevelCrossing { .. }
        );
        let fit_valid = match summary.fit_status {
            NumericFitStatus::Available => {
                summary.train.paired >= MIN_NUMERIC_TRAIN_PAIRS
                    && summary.fit.is_some_and(|model| {
                        [model.intercept, model.slope, model.train_mean_outcome]
                            .into_iter()
                            .all(f64::is_finite)
                    })
            }
            NumericFitStatus::InsufficientPairs => {
                !fitted && summary.train.paired < MIN_NUMERIC_TRAIN_PAIRS
            }
            NumericFitStatus::ConstantPredictor => {
                !fitted
                    && summary.train.paired >= MIN_NUMERIC_TRAIN_PAIRS
                    && summary.train.pearson.is_none()
            }
        };
        if self.kind != "hypothesis_study"
            || self.schema != SCHEMA
            || self.code_version != CODE_VERSION
            || self.quality != QUALITY
            || self.total_rows != range.expected_bars as usize
            || self.row_pages.len() != self.total_rows.div_ceil(PAGE_CAPACITY)
            || summary.predictor_unit != checked.unit
            || summary.crossing_indicator != crossing
            || summary.independent_samples_assumed
            || summary.statistical_significance_verified
            || !fit_valid
            || !valid_association(&summary.train, split - horizon)
            || !valid_association(&summary.holdout, self.total_rows - split - horizon)
            || !valid_score(&summary.holdout_score, summary.holdout.paired, fitted)
            || !self.outcome_source.matches(&self.study.outcome_dataset)
            || summary.holdout_periods.len() != windows.len()
        {
            return Err(INVALID.into());
        }
        for ((start, end), period) in windows.into_iter().zip(&summary.holdout_periods) {
            let count = ((end - start) / range.timeframe_ms) as usize - horizon;
            if period.start_ms != start
                || period.end_ms != end
                || period.purged_tail_decisions != horizon
                || !valid_association(&period.association, count)
                || !valid_score(&period.score, period.association.paired, fitted)
            {
                return Err(INVALID.into());
            }
        }
        validate_sources(
            &self.study,
            &self.condition_sources,
            &self.alignment,
            self.total_rows,
        )
    }

    fn validate_row(&self, index: usize, row: &NumericObservation) -> Result<(), String> {
        let range = range(&self.study.outcome_dataset)?;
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
        let outcome_valid = match (expected, row.outcome) {
            (DecisionPartition::Purged, OutcomeValue::Purged)
            | (DecisionPartition::UnconfirmedTail, OutcomeValue::HorizonUnconfirmed) => true,
            (
                DecisionPartition::Train | DecisionPartition::Holdout,
                OutcomeValue::Observed { value },
            ) => value.is_finite(),
            (
                DecisionPartition::Train | DecisionPartition::Holdout,
                OutcomeValue::MissingPath | OutcomeValue::NonFinite,
            ) => true,
            (
                DecisionPartition::Train | DecisionPartition::Holdout,
                OutcomeValue::RightCensored,
            ) => self.summary.crossing_indicator,
            _ => false,
        };
        if row.partition != expected
            || row.decision_closed_ms != range.start_ms + (index as u64 + 1) * range.timeframe_ms
            || row.horizon_closed_ms
                != (end < self.total_rows)
                    .then(|| range.start_ms + (end as u64 + 1) * range.timeframe_ms)
            || row.predictor.is_some_and(|value| !value.is_finite())
            || !outcome_valid
        {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

pub(super) fn execute(
    store: &ResearchArtifactStore,
    study: HypothesisStudySpec,
    mut cancelled: impl FnMut() -> bool,
) -> Result<String, String> {
    let evaluated = evaluate(store, &study, &mut cancelled)?;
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
    let root = NumericRoot {
        kind: "hypothesis_study".into(),
        schema: SCHEMA.into(),
        code_version: CODE_VERSION.into(),
        operation_revisions: CompositionRevisions::capture(hypothesis_graphs(&study)),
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

pub(super) fn verify(store: &ResearchArtifactStore, root: &NumericRoot) -> Result<(), String> {
    CompositionRevisions::require(
        Some(&root.operation_revisions),
        hypothesis_graphs(&root.study),
    )?;
    let replay = evaluate(store, &root.study, || false)?;
    if replay.condition_sources != root.condition_sources
        || replay.alignment != root.alignment
        || replay.outcome_source != root.outcome_source
        || replay.result.summary != root.summary
        || replay.result.rows.len() != root.total_rows
    {
        return Err("HYPOTHESIS_NUMERIC_REEXECUTION_MISMATCH".into());
    }
    for (index, page) in root.row_pages.iter().enumerate() {
        let rows: Vec<NumericObservation> = result::read_bounded_evidence(store, page)?;
        let start = index * PAGE_CAPACITY;
        let end = (start + PAGE_CAPACITY).min(replay.result.rows.len());
        if rows.as_slice() != &replay.result.rows[start..end] {
            return Err("HYPOTHESIS_NUMERIC_REEXECUTION_MISMATCH".into());
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(in crate::analytics) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    expires_at_ms: Option<u64>,
    root: &NumericRoot,
    cursor: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    if limit == 0 {
        return Err("INVALID_RESULT_LIMIT".into());
    }
    let offset = cursor.map_or(0, |token| token.offset);
    let summary = &root.summary;
    let mut header = json!({
        "schema":SCHEMA,"job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "quality":root.quality,"condition_sources":root.condition_sources,"alignment":root.alignment,
        "outcome_source":root.outcome_source,"outcome":root.study.outcome,"version":root.study.version,
        "predictor_unit":summary.predictor_unit,"target_unit":"ratio","crossing_indicator":summary.crossing_indicator,
        "decision_range":range(&root.study.outcome_dataset)?,
        "fit_status":summary.fit_status,"fit":summary.fit,"min_train_pairs":MIN_NUMERIC_TRAIN_PAIRS,
        "baseline":"frozen_train_mean","inference":"descriptive_only",
        "independent_samples_assumed":false,"statistical_significance_verified":false,
        "multiple_testing_control":"not_performed","trading_authority":false,
        "total_observations":root.total_rows,
    });
    let summaries = || {
        let mut rows = vec![
            json!({"kind":"association","partition":"train","summary":summary.train}),
            json!({"kind":"association","partition":"holdout","summary":summary.holdout,"score":summary.holdout_score}),
        ];
        rows.extend(
            summary
                .holdout_periods
                .iter()
                .map(|period| json!({"kind":"holdout_period","period":period})),
        );
        rows
    };
    let (rows, total) = match view {
        ResearchResultView::Summary => {
            header["view"] = json!("summary");
            let summaries = summaries();
            let summary_count = summaries.len();
            let total = root.total_rows + summary_count;
            if offset >= total {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            let mut rows = summaries
                .into_iter()
                .skip(offset)
                .take(limit as usize)
                .collect::<Vec<_>>();
            let row_offset = (offset + rows.len()).saturating_sub(summary_count);
            let remaining = limit as usize - rows.len();
            if remaining > 0 && row_offset < root.total_rows {
                let observations: Vec<NumericObservation> = result::read_page_window(
                    store,
                    &root.row_pages,
                    root.total_rows,
                    PAGE_CAPACITY,
                    row_offset,
                    remaining as u16,
                    row_offset > 0,
                )?;
                for (index, observation) in observations.iter().enumerate() {
                    root.validate_row(row_offset + index, observation)?;
                    rows.push(json!({"kind":"observation","observation":observation}));
                }
            }
            (rows, total)
        }
        ResearchResultView::Export => {
            let mut rows = recipe(&root.study)?;
            rows.extend(summaries());
            if offset >= rows.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            verify(store, root)?;
            header["view"] = json!("export");
            header["schema"] = json!("okx.research.numeric-hypothesis-export/v1");
            header["operation_revisions"] = json!(root.operation_revisions);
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
            header["integrity"] = json!({
                "source_checksums_verified":true,"row_checksums_verified":true,
                "operation_revisions_verified":true,"semantic_reexecution_verified":true,
                "historical_publication_verified":false,"statistical_significance_verified":false,
            });
            let total = rows.len();
            (
                rows.into_iter().skip(offset).take(limit as usize).collect(),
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
