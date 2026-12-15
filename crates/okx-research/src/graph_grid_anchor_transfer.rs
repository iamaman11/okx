//! Descriptive out-of-sample transfer of one previously train-selected graph.
//!
//! The first, chronologically earlier Grid supplies the immutable anchor.
//! Every later Grid may independently select a different local train winner;
//! the *anchor* candidate's already-persisted holdout is the only outcome
//! aggregated here. The Research service must verify all source lineages and
//! snapshots before invoking this pure, bounded function. This module does
//! not fetch candles, replay a strategy, rerank candidates or compound NAV.
use crate::canonical_sha256;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const SCOPE: &str = "GRAPH_GRID_ANCHOR_TRANSFER";
pub const SCHEMA: &str = "okx.research.graph-grid-anchor-transfer/v1";
pub const MIN_TARGET_PERIODS: usize = 1;
pub const MAX_TARGET_PERIODS: usize = 8;
pub const MIN_HOLDOUT_BARS: usize = 24;
const OPEN_NAV: f64 = 10_000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridAnchorTransferMetrics {
    pub pnl: f64,
    pub fees: f64,
    pub trades: usize,
}

/// Service-attested immutable GraphGrid v2 evidence, not caller-authored PnL.
/// `anchor_holdout` is the same fixed anchor graph on each source's OOS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridAnchorTransferSource {
    pub source_job_id: String,
    pub source_artifact: String,
    pub dataset_artifact: String,
    pub selection_artifact: String,
    pub instrument: String,
    pub timeframe_ms: u64,
    /// Original whole Grid dataset, train plus holdout: [start, end).
    pub dataset_start_ms: u64,
    pub dataset_end_ms: u64,
    /// The original Grid holdout: [start, end), never a chosen subwindow.
    pub oos_start_ms: u64,
    pub oos_end_ms: u64,
    pub holdout_bar_count: usize,
    pub replay_code_version: String,
    pub anchor_variant_id: String,
    pub anchor_graph_hash: String,
    pub baseline_execution_hash: String,
    /// Locally train-selected winner for this source. None is permitted when
    /// that source's original train selection found no eligible candidate.
    pub local_selected_variant_id: Option<String>,
    pub local_selected_graph_hash: Option<String>,
    pub anchor_holdout: GraphGridAnchorTransferMetrics,
}

/// Percentage returns use a fresh 10,000 initial NAV for each separate OOS.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridAnchorTransferDistribution {
    pub mean_return_percent: f64,
    pub min_return_percent: f64,
    pub median_return_percent: f64,
    pub max_return_percent: f64,
    pub positive_periods: usize,
    pub negative_periods: usize,
    pub flat_periods: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridAnchorTransferResult {
    pub schema: String,
    pub evidence_scope: String,
    pub instrument: String,
    pub timeframe_ms: u64,
    pub holdout_bar_count: usize,
    pub replay_code_version: String,
    pub anchor_variant_id: String,
    pub anchor_graph_hash: String,
    pub baseline_execution_hash: String,
    pub period_count: usize,
    pub target_period_count: usize,
    pub anchor: GraphGridAnchorTransferSource,
    /// Chronologically ordered and strictly after the whole anchor dataset.
    pub targets: Vec<GraphGridAnchorTransferSource>,
    /// Describes ONLY target holdouts; anchor performance is never pooled.
    pub target_summary: GraphGridAnchorTransferDistribution,
    pub local_selection_agreement_count: usize,
    pub local_selection_disagreement_count: usize,
    pub local_selection_missing_count: usize,
    pub result_hash: String,
    /// The anchor's original train-only choice, not a retrospectively
    /// reselected target-specific winner, is pinned by source verification.
    pub fixed_anchor_choice_verified: bool,
    /// Choosing the already completed source set does not establish a
    /// timestamped ex-ante preregistration or the venue publication time.
    pub source_set_preregistration_verified: bool,
    pub historical_publication_time_verified: bool,
    pub statistical_independence_verified: bool,
    pub statistical_significance_verified: bool,
    pub selection_uses_holdout: bool,
    pub oos_ranking_performed: bool,
    pub portfolio_compounding_performed: bool,
    pub trading_authority: bool,
}

fn reject(reason: &str) -> String {
    format!("{SCOPE}_{reason}")
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_job_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_source(value: &GraphGridAnchorTransferSource) -> Result<(), String> {
    if !valid_job_id(&value.source_job_id)
        || ![
            &value.source_artifact,
            &value.dataset_artifact,
            &value.selection_artifact,
            &value.anchor_graph_hash,
            &value.baseline_execution_hash,
        ]
        .iter()
        .all(|hash| valid_sha256(hash))
        || value.instrument.is_empty()
        || value.instrument.len() > 64
        || value.timeframe_ms == 0
        || value.dataset_start_ms >= value.dataset_end_ms
        || value.oos_start_ms <= value.dataset_start_ms
        || value.oos_end_ms != value.dataset_end_ms
        || value.oos_start_ms >= value.oos_end_ms
        || u64::try_from(value.holdout_bar_count)
            .ok()
            .and_then(|bars| bars.checked_mul(value.timeframe_ms))
            != value.oos_end_ms.checked_sub(value.oos_start_ms)
        || !(value.dataset_end_ms - value.dataset_start_ms).is_multiple_of(value.timeframe_ms)
        || value.replay_code_version.is_empty()
        || value.replay_code_version.len() > 128
        || value.anchor_variant_id.is_empty()
        || value.anchor_variant_id.len() > 64
        || !value.anchor_holdout.pnl.is_finite()
        || !value.anchor_holdout.fees.is_finite()
        || value.anchor_holdout.fees < 0.0
    {
        return Err(reject("INVALID_SOURCE"));
    }
    if value.holdout_bar_count < MIN_HOLDOUT_BARS {
        return Err(reject("INSUFFICIENT_HOLDOUT_BARS"));
    }
    match (
        value.local_selected_variant_id.as_deref(),
        value.local_selected_graph_hash.as_deref(),
    ) {
        (None, None) => {}
        (Some(id), Some(hash)) if !id.is_empty() && id.len() <= 64 && valid_sha256(hash) => {}
        _ => return Err(reject("INVALID_LOCAL_SELECTION")),
    }
    Ok(())
}

fn target_distribution(
    targets: &[GraphGridAnchorTransferSource],
) -> Result<GraphGridAnchorTransferDistribution, String> {
    let mut values = targets
        .iter()
        .map(|source| source.anchor_holdout.pnl * 100.0 / OPEN_NAV)
        .collect::<Vec<_>>();
    if values.is_empty() || values.iter().any(|value| !value.is_finite()) {
        return Err(reject("NONFINITE_DISTRIBUTION"));
    }
    values.sort_by(f64::total_cmp);
    let mut sum = 0.0;
    for value in &values {
        sum += value;
        if !sum.is_finite() {
            return Err(reject("NONFINITE_DISTRIBUTION"));
        }
    }
    let count = values.len();
    let median = if count.is_multiple_of(2) {
        values[count / 2 - 1] / 2.0 + values[count / 2] / 2.0
    } else {
        values[count / 2]
    };
    let positives = values.iter().filter(|v| **v > 0.0).count();
    let negatives = values.iter().filter(|v| **v < 0.0).count();
    Ok(GraphGridAnchorTransferDistribution {
        mean_return_percent: sum / count as f64,
        min_return_percent: values[0],
        median_return_percent: median,
        max_return_percent: values[count - 1],
        positive_periods: positives,
        negative_periods: negatives,
        flat_periods: count - positives - negatives,
    })
}

/// Aggregate one explicitly supplied anchor plus 1–8 later target Grids.
/// The input's first entry is the anchor and is NEVER replaced by sorting;
/// only the target entries are sorted chronologically. The service verifies
/// its immutable train winner and each target's matching OOS leaf beforehand.
pub fn aggregate_graph_grid_anchor_transfer(
    mut sources: Vec<GraphGridAnchorTransferSource>,
) -> Result<GraphGridAnchorTransferResult, String> {
    if !(MIN_TARGET_PERIODS + 1..=MAX_TARGET_PERIODS + 1).contains(&sources.len()) {
        return Err(reject("INVALID_PERIOD_COUNT"));
    }
    for source in &sources {
        valid_source(source)?;
    }
    let anchor = sources.remove(0);
    if anchor.local_selected_variant_id.as_deref() != Some(anchor.anchor_variant_id.as_str())
        || anchor.local_selected_graph_hash.as_deref() != Some(anchor.anchor_graph_hash.as_str())
    {
        return Err(reject("ANCHOR_NOT_SELECTED_ON_TRAIN"));
    }
    sources.sort_by(|left, right| {
        (
            left.dataset_start_ms,
            left.dataset_end_ms,
            &left.source_artifact,
        )
            .cmp(&(
                right.dataset_start_ms,
                right.dataset_end_ms,
                &right.source_artifact,
            ))
    });
    let mut seen_jobs = BTreeSet::from([anchor.source_job_id.as_str()]);
    let mut seen_artifacts = BTreeSet::from([anchor.source_artifact.as_str()]);
    let mut seen_datasets = BTreeSet::from([anchor.dataset_artifact.as_str()]);
    let mut previous_end = anchor.dataset_end_ms;
    let mut agreed = 0usize;
    let mut disagreed = 0usize;
    let mut missing = 0usize;
    for source in &sources {
        if !seen_jobs.insert(source.source_job_id.as_str())
            || !seen_artifacts.insert(source.source_artifact.as_str())
            || !seen_datasets.insert(source.dataset_artifact.as_str())
        {
            return Err(reject("DUPLICATE_SOURCE"));
        }
        if source.dataset_start_ms < previous_end {
            return Err(reject("NONCHRONOLOGICAL_OR_OVERLAPPING_SOURCE"));
        }
        previous_end = source.dataset_end_ms;
        if source.holdout_bar_count != anchor.holdout_bar_count {
            return Err(reject("HOLDOUT_LENGTH_MISMATCH"));
        }
        if source.instrument != anchor.instrument
            || source.timeframe_ms != anchor.timeframe_ms
            || source.replay_code_version != anchor.replay_code_version
            || source.anchor_variant_id != anchor.anchor_variant_id
            || source.anchor_graph_hash != anchor.anchor_graph_hash
            || source.baseline_execution_hash != anchor.baseline_execution_hash
        {
            return Err(reject("INCOMPATIBLE_SOURCE"));
        }
        match (
            source.local_selected_variant_id.as_deref(),
            source.local_selected_graph_hash.as_deref(),
        ) {
            (None, None) => missing += 1,
            (Some(id), Some(graph))
                if id == anchor.anchor_variant_id.as_str()
                    && graph == anchor.anchor_graph_hash.as_str() =>
            {
                agreed += 1;
            }
            (Some(_), Some(_)) => disagreed += 1,
            _ => unreachable!("valid_source checked optional selection pairing"),
        }
    }
    // Release the identity-set borrows before moving the owned source values
    // into their immutable result representation.
    drop((seen_jobs, seen_artifacts, seen_datasets));
    let summary = target_distribution(&sources)?;
    let result_hash = canonical_sha256(&(
        SCHEMA, &anchor, &sources, &summary, agreed, disagreed, missing,
    ))
    .map_err(|_| reject("HASH_FAILED"))?;
    Ok(GraphGridAnchorTransferResult {
        schema: SCHEMA.into(),
        evidence_scope: "fixed_earlier_train_winner_retrospective_later_oos_transfer".into(),
        instrument: anchor.instrument.clone(),
        timeframe_ms: anchor.timeframe_ms,
        holdout_bar_count: anchor.holdout_bar_count,
        replay_code_version: anchor.replay_code_version.clone(),
        anchor_variant_id: anchor.anchor_variant_id.clone(),
        anchor_graph_hash: anchor.anchor_graph_hash.clone(),
        baseline_execution_hash: anchor.baseline_execution_hash.clone(),
        period_count: sources.len() + 1,
        target_period_count: sources.len(),
        anchor,
        targets: sources,
        target_summary: summary,
        local_selection_agreement_count: agreed,
        local_selection_disagreement_count: disagreed,
        local_selection_missing_count: missing,
        result_hash,
        fixed_anchor_choice_verified: true,
        source_set_preregistration_verified: false,
        historical_publication_time_verified: false,
        statistical_independence_verified: false,
        statistical_significance_verified: false,
        selection_uses_holdout: false,
        oos_ranking_performed: false,
        portfolio_compounding_performed: false,
        trading_authority: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(index: u64) -> String {
        format!("sha256:{index:064x}")
    }

    fn source(index: u64, pnl: f64) -> GraphGridAnchorTransferSource {
        let start = (index - 1) * 120_000;
        let end = start + 120_000;
        GraphGridAnchorTransferSource {
            source_job_id: format!("{index:064x}"),
            source_artifact: sha(index),
            dataset_artifact: sha(index + 20),
            selection_artifact: sha(index + 30),
            instrument: "BTC-USDT".into(),
            timeframe_ms: 1_000,
            dataset_start_ms: start,
            dataset_end_ms: end,
            oos_start_ms: end - 36_000,
            oos_end_ms: end,
            holdout_bar_count: 36,
            replay_code_version: "causal-test/v1".into(),
            anchor_variant_id: "q75".into(),
            anchor_graph_hash: sha(40),
            baseline_execution_hash: sha(41),
            local_selected_variant_id: Some("q75".into()),
            local_selected_graph_hash: Some(sha(40)),
            anchor_holdout: GraphGridAnchorTransferMetrics {
                pnl,
                fees: 2.0,
                trades: 3,
            },
        }
    }

    #[test]
    fn fixed_anchor_is_retained_when_later_train_winners_disagree() {
        let anchor = source(1, 999.0);
        let agreed = source(2, 100.0);
        let mut disagreed = source(3, -50.0);
        disagreed.local_selected_variant_id = Some("q25".into());
        disagreed.local_selected_graph_hash = Some(sha(99));
        let mut missing = source(4, 0.0);
        missing.local_selected_variant_id = None;
        missing.local_selected_graph_hash = None;
        let report = aggregate_graph_grid_anchor_transfer(vec![
            anchor.clone(),
            missing.clone(),
            disagreed.clone(),
            agreed.clone(),
        ])
        .unwrap();
        let reordered =
            aggregate_graph_grid_anchor_transfer(vec![anchor, agreed, disagreed, missing]).unwrap();
        assert_eq!(report.result_hash, reordered.result_hash);
        assert_eq!(report.period_count, 4);
        assert_eq!(report.target_period_count, 3);
        assert_eq!(report.local_selection_agreement_count, 1);
        assert_eq!(report.local_selection_disagreement_count, 1);
        assert_eq!(report.local_selection_missing_count, 1);
        assert_eq!(report.targets[0].dataset_start_ms, 120_000);
        assert_eq!(report.targets[2].dataset_start_ms, 360_000);
        assert_eq!(report.target_summary.mean_return_percent, 1.0 / 6.0);
        assert_eq!(report.target_summary.min_return_percent, -0.5);
        assert_eq!(report.target_summary.median_return_percent, 0.0);
        assert_eq!(report.target_summary.max_return_percent, 1.0);
        assert_eq!(report.target_summary.positive_periods, 1);
        assert_eq!(report.target_summary.negative_periods, 1);
        assert_eq!(report.target_summary.flat_periods, 1);
        assert!(report.fixed_anchor_choice_verified);
        assert!(!report.source_set_preregistration_verified);
        assert!(!report.historical_publication_time_verified);
        assert!(!report.statistical_significance_verified);
        assert!(!report.statistical_independence_verified);
        assert!(!report.portfolio_compounding_performed);
        assert!(!report.selection_uses_holdout);
        assert!(!report.oos_ranking_performed);
        assert!(!report.trading_authority);
        // The anchor's +9.99% is not mixed into target-only performance.
        assert_ne!(report.target_summary.mean_return_percent, 9.99);
    }

    #[test]
    fn rejects_later_sources_overlapping_the_anchor_or_each_other() {
        let anchor = source(1, 100.0);
        let mut overlap_anchor = source(2, 20.0);
        overlap_anchor.dataset_start_ms = 100_000;
        let error =
            aggregate_graph_grid_anchor_transfer(vec![anchor.clone(), overlap_anchor]).unwrap_err();
        assert_eq!(error, reject("NONCHRONOLOGICAL_OR_OVERLAPPING_SOURCE"));
        let mut overlap_target = source(3, 30.0);
        overlap_target.dataset_start_ms = 235_000;
        let error =
            aggregate_graph_grid_anchor_transfer(vec![anchor, source(2, 10.0), overlap_target])
                .unwrap_err();
        assert_eq!(error, reject("NONCHRONOLOGICAL_OR_OVERLAPPING_SOURCE"));
    }

    #[test]
    fn rejects_anchor_that_was_not_originally_selected_on_train() {
        let mut anchor = source(1, 20.0);
        anchor.local_selected_variant_id = Some("q25".into());
        anchor.local_selected_graph_hash = Some(sha(99));
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![anchor, source(2, 10.0)]).unwrap_err(),
            reject("ANCHOR_NOT_SELECTED_ON_TRAIN")
        );
    }

    #[test]
    fn enforces_exact_graph_economics_horizon_replay_and_source_identity() {
        let first = source(1, 10.0);
        for mismatch in [
            "graph",
            "execution",
            "horizon",
            "version",
            "instrument",
            "timeframe",
        ] {
            let mut second = source(2, 20.0);
            match mismatch {
                "graph" => second.anchor_graph_hash = sha(90),
                "execution" => second.baseline_execution_hash = sha(90),
                "horizon" => {
                    second.holdout_bar_count = 35;
                    second.oos_start_ms += 1_000;
                }
                "version" => second.replay_code_version.push_str("-changed"),
                "instrument" => second.instrument = "ETH-USDT".into(),
                "timeframe" => {
                    second.timeframe_ms = 2_000;
                    second.holdout_bar_count = 18;
                    second.oos_start_ms = second.oos_end_ms - 36_000;
                }
                _ => unreachable!(),
            }
            let error =
                aggregate_graph_grid_anchor_transfer(vec![first.clone(), second]).unwrap_err();
            assert!(
                [
                    "GRAPH_GRID_ANCHOR_TRANSFER_INCOMPATIBLE_SOURCE",
                    "GRAPH_GRID_ANCHOR_TRANSFER_HOLDOUT_LENGTH_MISMATCH",
                    "GRAPH_GRID_ANCHOR_TRANSFER_INSUFFICIENT_HOLDOUT_BARS",
                ]
                .contains(&error.as_str()),
                "unexpected {mismatch}: {error}"
            );
        }
        let mut duplicate = source(2, 10.0);
        duplicate.source_artifact = first.source_artifact.clone();
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![first, duplicate]).unwrap_err(),
            reject("DUPLICATE_SOURCE")
        );
    }

    #[test]
    fn distinguishes_short_and_unequal_holdout_windows() {
        let anchor = source(1, 10.0);
        let mut target = source(2, 20.0);
        target.holdout_bar_count = MIN_HOLDOUT_BARS - 1;
        target.oos_start_ms = target.oos_end_ms - target.holdout_bar_count as u64 * 1_000;
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![anchor.clone(), target.clone()])
                .unwrap_err(),
            "GRAPH_GRID_ANCHOR_TRANSFER_INSUFFICIENT_HOLDOUT_BARS"
        );
        target.holdout_bar_count = MIN_HOLDOUT_BARS;
        target.oos_start_ms = target.oos_end_ms - target.holdout_bar_count as u64 * 1_000;
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![anchor, target]).unwrap_err(),
            "GRAPH_GRID_ANCHOR_TRANSFER_HOLDOUT_LENGTH_MISMATCH"
        );
    }

    #[test]
    fn refuses_invalid_metrics_refs_and_counts() {
        let anchor = source(1, 10.0);
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![anchor.clone()]).unwrap_err(),
            reject("INVALID_PERIOD_COUNT")
        );
        let mut many = vec![anchor.clone()];
        many.extend((2..=10).map(|index| source(index, 1.0)));
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(many).unwrap_err(),
            reject("INVALID_PERIOD_COUNT")
        );
        let mut nonfinite = source(2, f64::NAN);
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![anchor.clone(), nonfinite.clone()])
                .unwrap_err(),
            reject("INVALID_SOURCE")
        );
        nonfinite.anchor_holdout.pnl = 1.0;
        nonfinite.anchor_holdout.fees = -1.0;
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![anchor.clone(), nonfinite.clone()])
                .unwrap_err(),
            reject("INVALID_SOURCE")
        );
        nonfinite.anchor_holdout.fees = 0.0;
        nonfinite.source_artifact = "sha256:NOT_A_DIGEST".into();
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![anchor.clone(), nonfinite.clone()])
                .unwrap_err(),
            reject("INVALID_SOURCE")
        );
        nonfinite.source_artifact = sha(2);
        nonfinite.local_selected_variant_id = None;
        assert_eq!(
            aggregate_graph_grid_anchor_transfer(vec![anchor, nonfinite]).unwrap_err(),
            reject("INVALID_LOCAL_SELECTION")
        );
    }
}
