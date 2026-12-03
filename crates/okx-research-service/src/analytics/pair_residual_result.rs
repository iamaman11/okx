//! Explicit, bounded presentation of versioned descriptive return models.
//! Neither source SHA nor a sample checksum proves complete semantic replay.
use super::{
    pair_contracts::*,
    pair_residual::{
        PAIR_RESIDUAL_APPLICABILITY_RESULT_SCHEMA, PAIR_RESIDUAL_RESULT_SCHEMA,
        PAIR_RESIDUAL_TRAIN_RESULT_SCHEMA,
    },
    result::read_bounded_evidence,
    result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::{PairResidualModel, ResearchResultView};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultVersion {
    FixedBetaV1,
    TrainPrefixV2,
    ApplicabilityV3,
}

impl ResultVersion {
    const fn sample_scope(self) -> &'static str {
        match self {
            Self::FixedBetaV1 => "first_50_decisions_only",
            Self::TrainPrefixV2 | Self::ApplicabilityV3 => "holdout_head_25_tail_25",
        }
    }

    const fn export_schema(self) -> &'static str {
        match self {
            Self::FixedBetaV1 => "okx.research.pair-return-residual-export/v1",
            Self::TrainPrefixV2 => "okx.research.pair-return-residual-export/v2",
            Self::ApplicabilityV3 => "okx.research.pair-return-residual-export/v3",
        }
    }
}

const INVALID: &str = "PAIR_RESIDUAL_RESULT_MANIFEST_INVALID";
const BAD_SAMPLE: &str = "PAIR_RESIDUAL_RESULT_SAMPLE_INVALID";

fn grid_count(root: &ResidualRoot) -> Result<usize, String> {
    let p = &root.primary;
    if p.timeframe_ms == 0 || p.timeframe_ms != root.secondary.timeframe_ms {
        return Err(INVALID.into());
    }
    let count = p
        .end_ms
        .checked_sub(p.start_ms)
        .filter(|span| *span > 0 && *span % p.timeframe_ms == 0)
        .ok_or(INVALID)?
        / p.timeframe_ms;
    usize::try_from(count).map_err(|_| INVALID.into())
}

fn stats_valid(count: usize, stats: [Option<f64>; 3]) -> bool {
    if count == 0 {
        return stats.into_iter().all(|n| n.is_none());
    }
    stats.into_iter().all(|n| n.is_some_and(f64::is_finite))
        && stats[1].is_some_and(|n| n >= 0.0)
        && stats[2].is_some_and(|n| n >= 0.0)
}

pub(super) fn validate(root: &ResidualRoot) -> Result<(), String> {
    checked_version(root).map(|_| ())
}

fn checked_version(root: &ResidualRoot) -> Result<ResultVersion, String> {
    if root.kind != "pair_return_residual"
        || root.quality != "counterfactual_exact_closed_pair_returns_publication_time_unverified"
        || root.data_mode != "counterfactual"
        || root.join != "exact_closed"
        || root.source_proof != "immutable_sha256_verified_not_publication_time"
        || root.publication_time_verified
        || root.semantic_reexecution_verified
        || root.side_effects != "none"
    {
        return Err(INVALID.into());
    }
    root.model.validate().map_err(|_| INVALID)?;
    let total = grid_count(root)?;
    match (&root.summary, root.model) {
        (ResidualSummary::Fixed(s), PairResidualModel::FixedReturnBeta { beta }) => {
            if root.schema != PAIR_RESIDUAL_RESULT_SCHEMA
                || root.code_version != "pair-residual/1.fixed-beta-exact-native-returns"
                || root.sample_scope != ResultVersion::FixedBetaV1.sample_scope()
                || root.holdout_rows.is_some()
                || s.semantics != "descriptive_fixed_beta_return_residual_no_positions_or_trades"
                || s.quality != root.quality
                || s.availability_proven
                || s.total_decisions != total
                || s.beta != beta
                || s.beta_origin != "caller_assumption_unverified"
                || s.primary_return_unit != "ratio"
                || s.secondary_return_unit != "ratio"
                || s.residual_unit != "ratio"
                || s.beta_unit != "coefficient"
                || [
                    s.exact_closed_observations,
                    s.missing_no_completed,
                    s.missing_no_exact,
                    s.missing_value,
                    s.stale,
                ]
                .into_iter()
                .try_fold(0usize, usize::checked_add)
                    != Some(total)
                || s.paired_returns.checked_add(s.unavailable_returns) != Some(total)
                || [
                    s.missing_first_bar,
                    s.missing_previous_secondary,
                    s.missing_current_secondary,
                ]
                .into_iter()
                .try_fold(0usize, usize::checked_add)
                    != Some(s.unavailable_returns)
                || !stats_valid(
                    s.paired_returns,
                    [s.mean_residual, s.rms_residual, s.max_abs_residual],
                )
            {
                return Err(INVALID.into());
            }
            Ok(ResultVersion::FixedBetaV1)
        }
        (
            ResidualSummary::Train(s),
            PairResidualModel::TrainPrefixReturnOlsV1 { train_fraction_bps }
            | PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { train_fraction_bps },
        ) => {
            let extended = matches!(
                root.model,
                PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { .. }
            );
            let version = if extended {
                ResultVersion::ApplicabilityV3
            } else {
                ResultVersion::TrainPrefixV2
            };
            let valid_version = if extended {
                root.schema == PAIR_RESIDUAL_APPLICABILITY_RESULT_SCHEMA
                    && root.code_version == "pair-residual/3.train-prefix-oos-applicability"
                    && s.semantics
                        == "descriptive_train_prefix_return_ols_oos_applicability_no_signals_or_trades"
                    && s.applicability.as_ref().is_some_and(|a| {
                        a.residual_claims_valid()
                            && a.valid_for(
                                s.holdout_paired_returns,
                                s.rms_residual,
                                s.fit_issue.is_none(),
                            )
                    })
            } else {
                root.schema == PAIR_RESIDUAL_TRAIN_RESULT_SCHEMA
                    && root.code_version == "pair-residual/2.frozen-train-prefix-return-ols"
                    && s.semantics
                        == "descriptive_train_prefix_return_ols_holdout_residual_no_positions_or_trades"
                    && s.applicability.is_none()
            };
            let split = total
                .checked_mul(usize::from(train_fraction_bps))
                .map(|n| n / 10_000)
                .ok_or(INVALID)?;
            let holdout = total.checked_sub(split).ok_or(INVALID)?;
            if !valid_version
                || root.sample_scope != version.sample_scope()
                || s.quality != root.quality
                || s.availability_proven
                || s.total_decisions != total
                || s.train_fraction_bps != train_fraction_bps
                || s.split_index != split
                || s.train_valid_pairs >= split
                || Some(s.split_closed_ms)
                    != (split as u64)
                        .checked_mul(root.primary.timeframe_ms)
                        .and_then(|ms| root.primary.start_ms.checked_add(ms))
                || holdout == 0
                || root.holdout_rows != Some(holdout)
                || s.holdout_decisions != holdout
                || s.holdout_paired_returns
                    .checked_add(s.holdout_unavailable_returns)
                    != Some(holdout)
                || [
                    s.exact_closed_observations,
                    s.missing_no_completed,
                    s.missing_no_exact,
                    s.missing_value,
                    s.stale,
                ]
                .into_iter()
                .try_fold(0usize, usize::checked_add)
                    != Some(total)
                || s.beta_origin != "causally_fitted_train_prefix_only"
                || s.primary_return_unit != "ratio"
                || s.secondary_return_unit != "ratio"
                || s.residual_unit != "ratio"
                || s.alpha_unit != "ratio"
                || s.beta_unit != "coefficient"
                || s.fit_status != FitStatus::from_issue(s.fit_issue)
                || !stats_valid(
                    s.holdout_paired_returns,
                    [s.mean_residual, s.rms_residual, s.max_abs_residual],
                )
            {
                return Err(INVALID.into());
            }
            if s.fit_issue.is_none() {
                if s.fitted_alpha.is_none_or(|n| !n.is_finite())
                    || s.fitted_beta
                        .is_none_or(|n| !n.is_finite() || n.abs() > PairResidualModel::MAX_ABS_BETA)
                {
                    return Err(INVALID.into());
                }
            } else if s.fitted_alpha.is_some()
                || s.fitted_beta.is_some()
                || s.holdout_paired_returns != 0
            {
                return Err(INVALID.into());
            }
            Ok(version)
        }
        _ => Err(INVALID.into()),
    }
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum SampleRows {
    Fixed(Vec<FixedResidualSample>),
    Train(Vec<TrainResidualSample>),
}

impl SampleRows {
    fn len(&self) -> usize {
        match self {
            Self::Fixed(rows) => rows.len(),
            Self::Train(rows) => rows.len(),
        }
    }
}

fn expected_close(root: &ResidualRoot, index: usize) -> Result<u64, String> {
    (index as u64)
        .checked_add(1)
        .and_then(|n| n.checked_mul(root.primary.timeframe_ms))
        .and_then(|n| n.checked_add(root.primary.start_ms))
        .ok_or_else(|| BAD_SAMPLE.to_owned())
}

fn row_valid(
    returns: [Option<f64>; 3],
    reason: Option<RowGap>,
    source_gap: Option<super::joint_contracts::JointGap>,
    fit: Option<FitIssue>,
    coefficients: Option<(f64, f64)>,
    first: bool,
) -> bool {
    let [y, x, residual] = returns;
    if !returns.into_iter().all(|n| n.is_none_or(f64::is_finite)) {
        return false;
    }
    match reason {
        None => {
            let (Some(y), Some(x), Some(actual), Some((alpha, beta))) =
                (y, x, residual, coefficients)
            else {
                return false;
            };
            let expected = y - alpha - beta * x;
            source_gap.is_none()
                && expected.is_finite()
                && (actual - expected).abs() <= 1e-9 * (1.0 + expected.abs())
        }
        Some(RowGap::FirstBar) => first && residual.is_none() && source_gap.is_none(),
        Some(RowGap::PreviousSourceUnavailable | RowGap::CurrentSourceUnavailable) => {
            residual.is_none() && source_gap.is_some()
        }
        Some(reason) => {
            reason.fit_issue().is_some()
                && reason.fit_issue() == fit
                && residual.is_none()
                && source_gap.is_none()
        }
    }
}

fn bounded_sample(
    store: &ResearchArtifactStore,
    root: &ResidualRoot,
) -> Result<SampleRows, String> {
    let count = root.sample_rows;
    if !(1..=50).contains(&count) || root.total_rows != count {
        return Err(BAD_SAMPLE.into());
    }
    match &root.summary {
        ResidualSummary::Fixed(s) => {
            let rows: Vec<FixedResidualSample> =
                read_bounded_evidence(store, &root.row_pages[0]).map_err(|_| BAD_SAMPLE)?;
            if rows.len() != count || count != s.total_decisions.min(50) {
                return Err(BAD_SAMPLE.into());
            }
            for (index, row) in rows.iter().enumerate() {
                if row.decision_closed_ms != expected_close(root, index)?
                    || !row_valid(
                        [
                            row.primary_return,
                            row.secondary_return,
                            row.residual_return,
                        ],
                        row.unavailable_reason,
                        row.secondary_source_gap,
                        None,
                        Some((0.0, s.beta)),
                        index == 0,
                    )
                {
                    return Err(BAD_SAMPLE.into());
                }
            }
            Ok(SampleRows::Fixed(rows))
        }
        ResidualSummary::Train(s) => {
            let rows: Vec<TrainResidualSample> =
                read_bounded_evidence(store, &root.row_pages[0]).map_err(|_| BAD_SAMPLE)?;
            let holdout = s.holdout_decisions;
            if rows.len() != count || count != holdout.min(50) {
                return Err(BAD_SAMPLE.into());
            }
            for (index, row) in rows.iter().enumerate() {
                let offset = if holdout <= 50 || index < 25 {
                    index
                } else {
                    holdout - 50 + index
                };
                let expected_index = s.split_index.checked_add(offset).ok_or(BAD_SAMPLE)?;
                if row.source_index != expected_index
                    || row.decision_closed_ms != expected_close(root, expected_index)?
                    || !row_valid(
                        [
                            row.primary_return,
                            row.secondary_return,
                            row.residual_return,
                        ],
                        row.unavailable_reason,
                        row.secondary_source_gap,
                        s.fit_issue,
                        s.fitted_alpha.zip(s.fitted_beta),
                        false,
                    )
                {
                    return Err(BAD_SAMPLE.into());
                }
            }
            Ok(SampleRows::Train(rows))
        }
    }
}

pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    result_id: &str,
    expires_at_ms: Option<u64>,
    root: &ResidualRoot,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    let version = checked_version(root)?;
    let primary = &root.primary;
    let secondary = &root.secondary;
    match view {
        ResearchResultView::Summary => {
            let rows = bounded_sample(store, root)?;
            Ok(json!({
                "view":"summary",
                "schema":root.schema,
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "summary":root.summary,
                "model":root.model,
                "join":"exact_closed",
                "primary":primary,
                "secondary":secondary,
                "quality":root.quality,
                "rows":rows,
                "sample_scope":version.sample_scope(),
                "total_rows":root.sample_rows,
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            let a = result_integrity::checked_typed_port(store, primary)?;
            let b = result_integrity::checked_typed_port(store, secondary)?;
            let sample = bounded_sample(store, root)?;
            Ok(json!({
                "view":"export",
                "schema":version.export_schema(),
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "integrity":{
                    "quality":"immutable_sources_verified_publication_unverified",
                    "source_artifacts":[a,b],
                    "sample_rows_checksum_verified":true,
                    "sample_rows":sample.len(),
                    "semantic_reexecution_verified":false,
                    "historical_publication_verified":false,
                    "semantics":"descriptive_dimensionless_return_residual_no_trades_or_portfolio",
                },
                "summary":root.summary,
                "model":root.model,
                "join":"exact_closed",
                "side_effects":"none",
            }))
        }
        _ => Err("PAIR_RESIDUAL_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
