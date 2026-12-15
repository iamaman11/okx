//! Bounded, descriptive cross-period evidence for one identical GraphGrid
//! graph, selected independently on each source's train prefix.
//!
//! Only already-verified, content-addressed temporal OOS reports enter this
//! pure aggregation. It never reads candles, replays a portfolio, joins NAVs
//! across independent starts, ranks candidates, or claims statistical proof.
use crate::canonical_sha256;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const SCOPE: &str = "GRAPH_GRID_OOS_MULTI_PERIOD";
pub const SCHEMA: &str = "okx.research.graph-grid-oos-multi-period/v1";
pub const MIN_PERIODS: usize = 2;
pub const MAX_PERIODS: usize = 8;
pub const MIN_HOLDOUT_BARS: usize = 24;
const OPEN_NAV: f64 = 10_000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosMultiPeriodMetrics {
    pub pnl: f64,
    pub fees: f64,
    pub trades: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosMultiPeriodCase {
    pub id: String,
    pub taker_fee_delta_bps: u16,
    pub slippage_delta_bps: u16,
    pub metrics: GraphGridOosMultiPeriodMetrics,
}

/// A service-verified temporal attribution artifact, not user-supplied
/// numerical observations. Each source retains its own *train-only* freeze.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosMultiPeriodSource {
    pub source_job_id: String,
    pub source_artifact: String,
    pub source_result_hash: String,
    pub dataset_artifact: String,
    pub selection_artifact: String,
    pub instrument: String,
    pub timeframe_ms: u64,
    /// Full original pinned range [start, end), including its train prefix.
    pub dataset_start_ms: u64,
    pub dataset_end_ms: u64,
    /// The source's holdout [start, end), a subset of its full pinned range.
    pub oos_start_ms: u64,
    pub oos_end_ms: u64,
    pub holdout_bar_count: usize,
    pub replay_code_version: String,
    pub selected_variant_id: String,
    pub selected_graph_hash: String,
    pub baseline_execution_hash: String,
    pub baseline: GraphGridOosMultiPeriodMetrics,
    pub scenarios: Vec<GraphGridOosMultiPeriodCase>,
}

/// Returns are percentages of the fixed 10,000 starting NAV for *each*
/// separate holdout, never one compounded or pooled account.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosMultiPeriodDistribution {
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
pub struct GraphGridOosMultiPeriodCaseAggregate {
    pub id: String,
    pub taker_fee_delta_bps: u16,
    pub slippage_delta_bps: u16,
    pub distribution: GraphGridOosMultiPeriodDistribution,
    /// Average of (cost-case PnL - baseline PnL)/10,000 * 100, across
    /// equally long but independently initialised source portfolios.
    pub mean_deterioration_percent: f64,
    pub positive_to_nonpositive_flips: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphGridOosMultiPeriodResult {
    pub schema: String,
    pub evidence_scope: String,
    pub instrument: String,
    pub timeframe_ms: u64,
    pub holdout_bar_count: usize,
    pub replay_code_version: String,
    pub selected_variant_id: String,
    pub selected_graph_hash: String,
    pub baseline_execution_hash: String,
    pub period_count: usize,
    /// Chronological order is mandatory regardless of caller input order.
    pub periods: Vec<GraphGridOosMultiPeriodSource>,
    pub baseline_summary: GraphGridOosMultiPeriodDistribution,
    pub scenario_summaries: Vec<GraphGridOosMultiPeriodCaseAggregate>,
    pub result_hash: String,
    pub disjoint_dataset_ranges_verified: bool,
    /// Each original source was selected on *its own* train prefix; the
    /// selected graph identity matches but no global anchor was frozen.
    pub global_frozen_selection_verified: bool,
    pub statistical_independence_verified: bool,
    pub source_set_preregistration_verified: bool,
    pub full_grid_semantic_reexecution_verified: bool,
    pub statistical_significance_verified: bool,
    pub original_grid_selection_unchanged: bool,
    pub selection_uses_holdout: bool,
    pub oos_ranking_performed: bool,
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

fn valid_metrics(value: &GraphGridOosMultiPeriodMetrics) -> bool {
    value.pnl.is_finite() && value.fees.is_finite() && value.fees >= 0.0
}

fn valid_case_id(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn valid_source(source: &GraphGridOosMultiPeriodSource) -> Result<(), String> {
    if !valid_job_id(&source.source_job_id)
        || ![
            &source.source_artifact,
            &source.source_result_hash,
            &source.dataset_artifact,
            &source.selection_artifact,
            &source.selected_graph_hash,
            &source.baseline_execution_hash,
        ]
        .iter()
        .all(|value| valid_sha256(value))
        || source.instrument.is_empty()
        || source.instrument.len() > 64
        || source.timeframe_ms == 0
        || source.dataset_start_ms >= source.dataset_end_ms
        || source.oos_start_ms < source.dataset_start_ms
        || source.oos_start_ms >= source.oos_end_ms
        || source.oos_end_ms > source.dataset_end_ms
        || source.holdout_bar_count < MIN_HOLDOUT_BARS
        || source.replay_code_version.is_empty()
        || source.selected_variant_id.is_empty()
        || !valid_metrics(&source.baseline)
    {
        return Err(reject("INVALID_SOURCE"));
    }
    if !(1..=4).contains(&source.scenarios.len()) {
        return Err(reject("INVALID_SCENARIO_COUNT"));
    }
    let mut ids = BTreeSet::new();
    let mut costs = BTreeSet::new();
    for case in &source.scenarios {
        if !valid_case_id(&case.id)
            || !ids.insert(&case.id)
            || (case.taker_fee_delta_bps == 0 && case.slippage_delta_bps == 0)
            || case.taker_fee_delta_bps > 1000
            || case.slippage_delta_bps > 1000
            || !costs.insert((case.taker_fee_delta_bps, case.slippage_delta_bps))
            || !valid_metrics(&case.metrics)
        {
            return Err(reject("INVALID_SOURCE_SCENARIO"));
        }
    }
    Ok(())
}

fn distribution(
    pnls: impl Iterator<Item = f64>,
) -> Result<GraphGridOosMultiPeriodDistribution, String> {
    let mut values = pnls.map(|pnl| pnl * 100.0 / OPEN_NAV).collect::<Vec<_>>();
    if values.is_empty() || values.iter().any(|value| !value.is_finite()) {
        return Err(reject("NONFINITE_DISTRIBUTION"));
    }
    values.sort_by(f64::total_cmp);
    let count = values.len();
    let mut sum = 0.0;
    for value in &values {
        sum += value;
        if !sum.is_finite() {
            return Err(reject("NONFINITE_DISTRIBUTION"));
        }
    }
    let mean = sum / count as f64;
    let median = if count.is_multiple_of(2) {
        values[count / 2 - 1] / 2.0 + values[count / 2] / 2.0
    } else {
        values[count / 2]
    };
    let positive = values.iter().filter(|value| **value > 0.0).count();
    let negative = values.iter().filter(|value| **value < 0.0).count();
    Ok(GraphGridOosMultiPeriodDistribution {
        mean_return_percent: mean,
        min_return_percent: values[0],
        median_return_percent: median,
        max_return_percent: values[count - 1],
        positive_periods: positive,
        negative_periods: negative,
        flat_periods: count - positive - negative,
    })
}

/// Aggregate only verified, disjoint, equal-horizon source reports.
///
/// Sources are sorted chronologically; no result-based ordering or source
/// selection is introduced. Cross-source pre-registration, random sampling
/// and statistical independence are deliberately NOT claimed.
pub fn aggregate_graph_grid_oos_multi_period(
    mut sources: Vec<GraphGridOosMultiPeriodSource>,
) -> Result<GraphGridOosMultiPeriodResult, String> {
    if !(MIN_PERIODS..=MAX_PERIODS).contains(&sources.len()) {
        return Err(reject("INVALID_PERIOD_COUNT"));
    }
    for source in &sources {
        valid_source(source)?;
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
    let first = &sources[0];
    let mut seen_jobs = BTreeSet::new();
    let mut seen_artifacts = BTreeSet::new();
    let mut seen_datasets = BTreeSet::new();
    for (index, source) in sources.iter().enumerate() {
        if !seen_jobs.insert(source.source_job_id.as_str())
            || !seen_artifacts.insert(source.source_artifact.as_str())
            || !seen_datasets.insert(source.dataset_artifact.as_str())
        {
            return Err(reject("DUPLICATE_SOURCE"));
        }
        if index > 0 && source.dataset_start_ms < sources[index - 1].dataset_end_ms {
            return Err(reject("OVERLAPPING_DATASET_RANGES"));
        }
        if source.selected_variant_id != first.selected_variant_id
            || source.selected_graph_hash != first.selected_graph_hash
        {
            return Err(reject("SELECTED_GRAPH_MISMATCH"));
        }
        if source.instrument != first.instrument
            || source.timeframe_ms != first.timeframe_ms
            || source.replay_code_version != first.replay_code_version
            || source.baseline_execution_hash != first.baseline_execution_hash
            || source.holdout_bar_count != first.holdout_bar_count
        {
            return Err(reject("INCOMPATIBLE_SOURCE"));
        }
        if source.scenarios.len() != first.scenarios.len()
            || !source
                .scenarios
                .iter()
                .zip(&first.scenarios)
                .all(|(case, original)| {
                    case.id == original.id
                        && case.taker_fee_delta_bps == original.taker_fee_delta_bps
                        && case.slippage_delta_bps == original.slippage_delta_bps
                })
        {
            return Err(reject("INCOMPATIBLE_SCENARIOS"));
        }
    }
    let baseline = distribution(sources.iter().map(|source| source.baseline.pnl))?;
    let mut scenarios = Vec::with_capacity(first.scenarios.len());
    for case_index in 0..first.scenarios.len() {
        let source_case = &first.scenarios[case_index];
        let values = sources
            .iter()
            .map(|source| &source.scenarios[case_index])
            .collect::<Vec<_>>();
        let summary = distribution(values.iter().map(|case| case.metrics.pnl))?;
        let mut deterioration = 0.0;
        let mut flips = 0usize;
        for (source, case) in sources.iter().zip(&values) {
            deterioration += (case.metrics.pnl - source.baseline.pnl) * 100.0 / OPEN_NAV;
            if !deterioration.is_finite() {
                return Err(reject("NONFINITE_DISTRIBUTION"));
            }
            if source.baseline.pnl > 0.0 && case.metrics.pnl <= 0.0 {
                flips += 1;
            }
        }
        scenarios.push(GraphGridOosMultiPeriodCaseAggregate {
            id: source_case.id.clone(),
            taker_fee_delta_bps: source_case.taker_fee_delta_bps,
            slippage_delta_bps: source_case.slippage_delta_bps,
            distribution: summary,
            mean_deterioration_percent: deterioration / sources.len() as f64,
            positive_to_nonpositive_flips: flips,
        });
    }
    let result_hash = canonical_sha256(&(
        SCHEMA,
        &first.instrument,
        first.timeframe_ms,
        first.holdout_bar_count,
        &first.replay_code_version,
        &first.selected_variant_id,
        &first.selected_graph_hash,
        &first.baseline_execution_hash,
        &sources,
        &baseline,
        &scenarios,
    ))
    .map_err(|_| reject("HASH_FAILED"))?;
    Ok(GraphGridOosMultiPeriodResult {
        schema: SCHEMA.into(),
        evidence_scope: "descriptive_equal_horizon_independently_train_selected_graph".into(),
        instrument: first.instrument.clone(),
        timeframe_ms: first.timeframe_ms,
        holdout_bar_count: first.holdout_bar_count,
        replay_code_version: first.replay_code_version.clone(),
        selected_variant_id: first.selected_variant_id.clone(),
        selected_graph_hash: first.selected_graph_hash.clone(),
        baseline_execution_hash: first.baseline_execution_hash.clone(),
        period_count: sources.len(),
        periods: sources,
        baseline_summary: baseline,
        scenario_summaries: scenarios,
        result_hash,
        disjoint_dataset_ranges_verified: true,
        global_frozen_selection_verified: false,
        statistical_independence_verified: false,
        source_set_preregistration_verified: false,
        full_grid_semantic_reexecution_verified: false,
        statistical_significance_verified: false,
        original_grid_selection_unchanged: true,
        selection_uses_holdout: false,
        oos_ranking_performed: false,
        trading_authority: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(c: char) -> String {
        format!("sha256:{}", c.to_string().repeat(64))
    }

    fn source(index: u64, baseline: f64, adverse: f64) -> GraphGridOosMultiPeriodSource {
        let (start, end) = ((index - 1) * 120_000, index * 120_000);
        GraphGridOosMultiPeriodSource {
            source_job_id: format!("{index:064x}"),
            source_artifact: sha(char::from_digit(index as u32, 16).unwrap()),
            source_result_hash: sha('c'),
            dataset_artifact: sha(char::from_digit((index + 4) as u32, 16).unwrap()),
            selection_artifact: sha('d'),
            instrument: "BTC-USDT".into(),
            timeframe_ms: 1_000,
            dataset_start_ms: start,
            dataset_end_ms: end,
            oos_start_ms: end - 36_000,
            oos_end_ms: end,
            holdout_bar_count: 36,
            replay_code_version: "causal-test/v1".into(),
            selected_variant_id: "q75".into(),
            selected_graph_hash: sha('e'),
            baseline_execution_hash: sha('f'),
            baseline: GraphGridOosMultiPeriodMetrics {
                pnl: baseline,
                fees: 0.0,
                trades: 4,
            },
            scenarios: vec![GraphGridOosMultiPeriodCase {
                id: "fee_plus_5".into(),
                taker_fee_delta_bps: 5,
                slippage_delta_bps: 0,
                metrics: GraphGridOosMultiPeriodMetrics {
                    pnl: adverse,
                    fees: 10.0,
                    trades: 4,
                },
            }],
        }
    }

    #[test]
    fn order_independent_chronology_equal_horizons_and_sign_flip() {
        let first = source(1, 100.0, -10.0);
        let second = source(2, -50.0, -100.0);
        let sorted =
            aggregate_graph_grid_oos_multi_period(vec![first.clone(), second.clone()]).unwrap();
        let reversed = aggregate_graph_grid_oos_multi_period(vec![second, first]).unwrap();
        assert_eq!(sorted.result_hash, reversed.result_hash);
        assert_eq!(sorted.periods[0].dataset_start_ms, 0);
        assert_eq!(sorted.period_count, 2);
        assert_eq!(sorted.baseline_summary.mean_return_percent, 0.25);
        assert_eq!(sorted.baseline_summary.median_return_percent, 0.25);
        assert_eq!(sorted.baseline_summary.min_return_percent, -0.5);
        assert_eq!(sorted.baseline_summary.max_return_percent, 1.0);
        assert_eq!(sorted.baseline_summary.positive_periods, 1);
        assert_eq!(sorted.baseline_summary.negative_periods, 1);
        assert!((sorted.scenario_summaries[0].mean_deterioration_percent + 0.8).abs() < 1e-12);
        assert_eq!(
            sorted.scenario_summaries[0].positive_to_nonpositive_flips,
            1
        );
        assert!(sorted.disjoint_dataset_ranges_verified);
        assert!(!sorted.global_frozen_selection_verified);
        assert!(!sorted.statistical_independence_verified);
        assert!(!sorted.source_set_preregistration_verified);
        assert!(!sorted.statistical_significance_verified);
        assert!(!sorted.trading_authority);
        assert!(!sorted.oos_ranking_performed);
        assert!(!sorted.selection_uses_holdout);
    }

    #[test]
    fn overlapping_full_dataset_ranges_are_refused_even_if_oos_disjoint() {
        let first = source(1, 10.0, 5.0);
        let mut second = source(2, 11.0, 6.0);
        second.dataset_start_ms = 80_000;
        second.oos_start_ms = 204_000;
        let err = aggregate_graph_grid_oos_multi_period(vec![first, second]).unwrap_err();
        assert_eq!(err, reject("OVERLAPPING_DATASET_RANGES"));
    }

    #[test]
    fn source_ids_and_source_contract_must_match() {
        let first = source(1, 10.0, 5.0);
        let mut same = source(1, 11.0, 6.0);
        same.dataset_start_ms = 120_000;
        same.dataset_end_ms = 240_000;
        same.oos_start_ms = 204_000;
        same.oos_end_ms = 240_000;
        assert_eq!(
            aggregate_graph_grid_oos_multi_period(vec![first.clone(), same]).unwrap_err(),
            reject("DUPLICATE_SOURCE")
        );
        for mismatch in ["graph", "execution", "case", "bars", "instrument"] {
            let mut second = source(2, 11.0, 6.0);
            match mismatch {
                "graph" => second.selected_graph_hash = sha('a'),
                "execution" => second.baseline_execution_hash = sha('b'),
                "case" => second.scenarios[0].taker_fee_delta_bps = 7,
                "bars" => second.holdout_bar_count = 35,
                _ => second.instrument = "ETH-USDT".into(),
            }
            let err =
                aggregate_graph_grid_oos_multi_period(vec![first.clone(), second]).unwrap_err();
            let expected = match mismatch {
                "case" => reject("INCOMPATIBLE_SCENARIOS"),
                "graph" => reject("SELECTED_GRAPH_MISMATCH"),
                _ => reject("INCOMPATIBLE_SOURCE"),
            };
            assert_eq!(err, expected, "mismatch {mismatch}");
        }
    }

    #[test]
    fn nonfinite_money_or_duplicate_costs_refused() {
        let first = source(1, 10.0, 5.0);
        let mut second = source(2, 11.0, 6.0);
        second.scenarios[0].metrics.pnl = f64::NAN;
        assert_eq!(
            aggregate_graph_grid_oos_multi_period(vec![first.clone(), second]).unwrap_err(),
            reject("INVALID_SOURCE_SCENARIO")
        );
        let mut second = source(2, 11.0, 6.0);
        second.baseline.fees = -1.0;
        assert_eq!(
            aggregate_graph_grid_oos_multi_period(vec![first.clone(), second]).unwrap_err(),
            reject("INVALID_SOURCE")
        );
        let mut second = source(2, 11.0, 6.0);
        second.scenarios.push(second.scenarios[0].clone());
        assert_eq!(
            aggregate_graph_grid_oos_multi_period(vec![first, second]).unwrap_err(),
            reject("INVALID_SOURCE_SCENARIO")
        );
    }

    #[test]
    fn refuses_undercount_and_too_few_or_many_sources() {
        let first = source(1, 10.0, 5.0);
        assert_eq!(
            aggregate_graph_grid_oos_multi_period(vec![first.clone()]).unwrap_err(),
            reject("INVALID_PERIOD_COUNT")
        );
        let many = (1..=9).map(|index| source(index, 10.0, 5.0)).collect();
        assert_eq!(
            aggregate_graph_grid_oos_multi_period(many).unwrap_err(),
            reject("INVALID_PERIOD_COUNT")
        );
        let mut second = source(2, 11.0, 6.0);
        second.holdout_bar_count = 23;
        assert_eq!(
            aggregate_graph_grid_oos_multi_period(vec![first, second]).unwrap_err(),
            reject("INVALID_SOURCE")
        );
    }
}
