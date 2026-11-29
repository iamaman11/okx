//! P1-C1: train-only selection and multiple OOS economic trials for the
//! existing two-SPOT, single-cash portfolio. Graphs are evaluated once and
//! replayed with the same Decimal ledger as P1-B1; no trading path exists.

use super::{
    AnalyticsService, cpu_executor, pair_sources, portfolio_backtest, result::read_verified_result,
};
use okx_research::{ResearchArtifactStore, portfolio_replay, strategy_registry as replay};
use okx_research_protocol::analytics::{
    PortfolioSignalWeights, PortfolioValidationSpec, ResearchRequest, TargetExposureV1,
};
use okx_strategy_core::{
    joint_series::ClosedJoinPolicy,
    portfolio_validation::{
        PortfolioCandidateScore, expanding_portfolio_folds, selected_portfolio_index,
    },
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    str::FromStr,
    sync::{Arc, atomic::Ordering},
};

pub(super) const ROOT_SCHEMA: &str = "okx.research.spot-portfolio-validation/v1";
const MAX_PORTFOLIO_BARS: usize = portfolio_replay::MAX_PORTFOLIO_BARS;

/// Full derived evidence is deliberately not placed in the job root:
/// individual immutable child artifacts own the exact train/OOS/trade/equity
/// traces. Both source manifests and bounded fold summaries live in summary.
pub(super) struct ValidationComputed {
    pub summary: Value,
    pub fold_evidence: Vec<Value>,
}

pub(super) fn is_validation_job(service: &AnalyticsService, job_id: &str) -> Result<bool, String> {
    let job = service.jobs.get(job_id)?;
    let Some(root_id) = job.artifact.as_deref() else {
        return Ok(false);
    };
    let root: Value = read_verified_result(&service.artifacts, root_id)?;
    Ok(root["kind"] == "portfolio_validation")
}

fn target_from_signals(
    primary: Option<i8>,
    secondary: Option<i8>,
    weights: [PortfolioSignalWeights; 2],
) -> Result<portfolio_replay::PortfolioTargetExposure, String> {
    let exposure = okx_strategy_core::target_exposure::exposure_from_signals(
        primary, secondary, weights[0], weights[1],
    )
    .map_err(str::to_owned)?;
    Ok(match exposure {
        TargetExposureV1::SetWeights {
            primary_bps,
            secondary_bps,
        } => portfolio_replay::PortfolioTargetExposure::SetWeights {
            primary_bps,
            secondary_bps,
        },
        TargetExposureV1::NoTrade => portfolio_replay::PortfolioTargetExposure::NoTrade,
        TargetExposureV1::Unknown { reason } => {
            portfolio_replay::PortfolioTargetExposure::Unknown { reason }
        }
    })
}

fn generated_targets(
    signals: &[(Option<i8>, Option<i8>)],
    weights: [PortfolioSignalWeights; 2],
    warmup_bars: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<portfolio_replay::PortfolioTargetExposure>, String> {
    let mut targets = Vec::with_capacity(signals.len());
    for (index, &(primary, secondary)) in signals.iter().enumerate() {
        if index.is_multiple_of(1024) && cancelled() {
            return Err("CANCELLED".into());
        }
        if index + 1 < warmup_bars {
            targets.push(portfolio_replay::PortfolioTargetExposure::NoTrade);
        } else {
            targets.push(target_from_signals(primary, secondary, weights)?);
        }
    }
    Ok(targets)
}

fn decimal_field<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value[field]
        .as_str()
        .ok_or_else(|| "PORTFOLIO_VALIDATION_EXACT_FIELD_MISSING".into())
}

fn exact_decimal(text: &str) -> Result<Decimal, String> {
    Decimal::from_str(text).map_err(|_| "PORTFOLIO_VALIDATION_EXACT_FIELD_INVALID".into())
}

/// All replays use the v1 cash/position model, including the same next-open
/// timing, floor-to-lot, minimum quote notional, shared-cash and fee rules.
#[allow(clippy::too_many_arguments)]
fn replay_window(
    first: &[replay::Bar],
    second: &[replay::Bar],
    targets: &[portfolio_replay::PortfolioTargetExposure],
    rules: &portfolio_replay::PortfolioReplayRules,
    timeframe_ms: u64,
    start: usize,
    end: usize,
    taker_fee_bps: f64,
    slippage_bps: f64,
    cancelled: &impl Fn() -> bool,
) -> Result<portfolio_replay::PortfolioReplayResult, String> {
    portfolio_replay::replay_portfolio(
        first,
        second,
        targets,
        rules,
        taker_fee_bps,
        slippage_bps,
        timeframe_ms,
        start,
        end,
        cancelled,
    )
}

/// Deterministic full computation: the Export reader runs exactly this path
/// again over both SHA-verified sources, including every candidate train
/// ranking, frozen selected OOS ledger, buy/hold and cost-stress ledger.
pub(super) fn recompute(
    store: &ResearchArtifactStore,
    request: &ResearchRequest,
    cancelled: impl Fn() -> bool,
) -> Result<ValidationComputed, String> {
    let ResearchRequest::PortfolioBacktest {
        primary,
        secondary,
        primary_graph,
        secondary_graph,
        primary_weights,
        secondary_weights,
        rules,
        costs,
        validation: Some(validation),
        ..
    } = request
    else {
        return Err("PORTFOLIO_VALIDATION_REQUEST_KIND_MISMATCH".into());
    };
    request.validate_portfolio_backtest()?;
    let PortfolioValidationSpec::ExpandingWalkForward {
        train_fraction_bps,
        folds,
        candidates,
    } = validation;
    let declared = usize::try_from((primary.end_ms - primary.start_ms) / primary.timeframe_ms)
        .map_err(|_| "PORTFOLIO_VALIDATION_BARS_LIMIT")?;
    let range = okx_analysis::time_series::ClosedRange::strict(
        primary.start_ms,
        primary.end_ms,
        primary.timeframe_ms,
    )
    .map_err(|_| "PORTFOLIO_VALIDATION_RANGE_INVALID")?;
    let mut warmup_bars = 0usize;
    let mut graph_cells = 0u64;
    for (index, (port, graph)) in [(primary, primary_graph), (secondary, secondary_graph)]
        .into_iter()
        .enumerate()
    {
        let (needed, sources) =
            okx_research::graph_signal::preflight_graph_sources_closed(graph, range.expected_bars)?;
        warmup_bars = warmup_bars.max(needed);
        graph_cells = graph_cells
            .checked_add(
                range
                    .expected_bars
                    .checked_mul(graph.graph.steps.len() as u64)
                    .ok_or("PORTFOLIO_VALIDATION_CELLS_LIMIT")?,
            )
            .ok_or("PORTFOLIO_VALIDATION_CELLS_LIMIT")?;
        for source in sources {
            source.bind(&port.instrument, range, index)?;
        }
    }
    if graph_cells > 8_000_000 {
        return Err("PORTFOLIO_VALIDATION_CELLS_LIMIT".into());
    }
    let fold_plan =
        expanding_portfolio_folds(declared, *train_fraction_bps, *folds).map_err(str::to_owned)?;
    if fold_plan
        .first()
        .is_none_or(|fold| fold.train_end_index.saturating_sub(warmup_bars) < 60)
    {
        return Err("PORTFOLIO_VALIDATION_INSUFFICIENT_TRAIN".into());
    }
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let pair = pair_sources::load_pinned_spot_pair(
        store,
        primary,
        secondary,
        &cancelled,
        pair_sources::PairStudyKind::JointGraph,
    )?;
    if pair.primary_range != pair.secondary_range
        || pair.primary.bars.len() != pair.secondary.bars.len()
    {
        return Err("PORTFOLIO_VALIDATION_EXACT_GRID_REQUIRED".into());
    }
    let first = pair.primary.bars.as_ref().as_slice();
    let second = pair.secondary.bars.as_ref().as_slice();
    if first.len() != declared || first.len() > MAX_PORTFOLIO_BARS {
        return Err("PORTFOLIO_VALIDATION_SOURCE_COUNT_MISMATCH".into());
    }
    let native = okx_research::joint_graph::evaluate_joint_graph(
        pair.primary_range,
        &portfolio_backtest::checked_closed_bars(first)?,
        primary_graph,
        pair.secondary_range,
        &portfolio_backtest::checked_closed_bars(second)?,
        secondary_graph,
        ClosedJoinPolicy::ExactClosed,
        okx_strategy_core::query_plan::SeriesOp::And,
    )?;
    if native.rows.len() != declared {
        return Err("PORTFOLIO_VALIDATION_GRAPH_COUNT_MISMATCH".into());
    }
    let mut signals = Vec::with_capacity(declared);
    for row in native.rows {
        signals.push((
            row.primary_signal
                .map(portfolio_backtest::checked_signal)
                .transpose()?,
            row.secondary_signal
                .map(portfolio_backtest::checked_signal)
                .transpose()?,
        ));
    }
    let mut variants = Vec::with_capacity(candidates.len() + 1);
    variants.push(("base".to_owned(), [*primary_weights, *secondary_weights]));
    variants.extend(candidates.iter().map(|candidate| {
        (
            candidate.id.clone(),
            [candidate.primary_weights, candidate.secondary_weights],
        )
    }));
    let mut candidate_targets = Vec::with_capacity(variants.len());
    for (_, weights) in &variants {
        candidate_targets.push(generated_targets(
            &signals,
            *weights,
            warmup_bars,
            &cancelled,
        )?);
    }
    let replay_rules = portfolio_replay::PortfolioReplayRules {
        primary_lot_size: rules.primary_lot_size.clone(),
        secondary_lot_size: rules.secondary_lot_size.clone(),
        min_notional_quote: rules.min_notional_quote.clone(),
    };
    let mut fold_summaries = Vec::with_capacity(fold_plan.len());
    let mut fold_evidence = Vec::with_capacity(fold_plan.len());
    let (mut positive_oos_folds, mut beat_buy_hold_folds) = (0usize, 0usize);
    for fold in &fold_plan {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        // Selection is made exclusively from the chronological prefix
        // ending BEFORE this fold's holdout begins.
        let mut evaluated = Vec::with_capacity(variants.len());
        for (id, targets) in variants.iter().map(|v| &v.0).zip(&candidate_targets) {
            let train = replay_window(
                first,
                second,
                targets,
                &replay_rules,
                primary.timeframe_ms,
                warmup_bars,
                fold.train_end_index,
                costs.taker_fee_bps,
                costs.slippage_bps,
                &cancelled,
            )?;
            evaluated.push((id.clone(), train));
        }
        let ranking = evaluated
            .iter()
            .map(|(id, train)| PortfolioCandidateScore {
                id,
                train_pnl_exact: &train.summary.net_pnl_exact,
                train_max_drawdown_fraction: train.summary.max_drawdown_fraction,
            })
            .collect::<Vec<_>>();
        let selected = selected_portfolio_index(&ranking).map_err(str::to_owned)?;
        let selected_id = &variants[selected].0;
        let selected_train = &evaluated[selected].1;
        let selected_targets = &candidate_targets[selected];
        let selected_oos = replay_window(
            first,
            second,
            selected_targets,
            &replay_rules,
            primary.timeframe_ms,
            fold.oos_start_index,
            fold.oos_end_index,
            costs.taker_fee_bps,
            costs.slippage_bps,
            &cancelled,
        )?;
        let mut fixed = vec![portfolio_replay::PortfolioTargetExposure::NoTrade; declared];
        fixed[fold.oos_start_index - 1] = portfolio_replay::PortfolioTargetExposure::SetWeights {
            primary_bps: 5_000,
            secondary_bps: 5_000,
        };
        let buy_hold = replay_window(
            first,
            second,
            &fixed,
            &replay_rules,
            primary.timeframe_ms,
            fold.oos_start_index,
            fold.oos_end_index,
            costs.taker_fee_bps,
            costs.slippage_bps,
            &cancelled,
        )?;
        if exact_decimal(&selected_oos.summary.net_pnl_exact)? > Decimal::ZERO {
            positive_oos_folds += 1;
        }
        if exact_decimal(&selected_oos.summary.net_pnl_exact)?
            > exact_decimal(&buy_hold.summary.net_pnl_exact)?
        {
            beat_buy_hold_folds += 1;
        }
        // The same *frozen* candidate is replayed under three harder cost
        // assumptions. No scenario may reselect on the holdout.
        let scenarios = [
            ("fee_plus_5", costs.taker_fee_bps + 5.0, costs.slippage_bps),
            ("slip_plus_5", costs.taker_fee_bps, costs.slippage_bps + 5.0),
            (
                "joint_plus_10",
                costs.taker_fee_bps + 10.0,
                costs.slippage_bps + 10.0,
            ),
        ];
        let mut stress_summary = Vec::with_capacity(scenarios.len());
        let mut stress_evidence = Vec::with_capacity(scenarios.len());
        for (id, taker, slippage) in scenarios {
            let stressed = replay_window(
                first,
                second,
                selected_targets,
                &replay_rules,
                primary.timeframe_ms,
                fold.oos_start_index,
                fold.oos_end_index,
                taker,
                slippage,
                &cancelled,
            )?;
            stress_summary.push(json!({
                "id":id, "taker_fee_bps":taker, "slippage_bps":slippage,
                "oos_summary":stressed.summary, "oos_hash":stressed.hash,
            }));
            stress_evidence.push(json!({"id":id, "result":stressed}));
        }
        let score_summaries = evaluated
            .iter()
            .map(|(id, train)| {
                json!({
                    "id":id,
                    "train_net_pnl_exact":train.summary.net_pnl_exact,
                    "train_max_drawdown_fraction":train.summary.max_drawdown_fraction,
                    "train_hash":train.hash,
                    "train_summary":train.summary,
                })
            })
            .collect::<Vec<_>>();
        fold_summaries.push(json!({
            "fold_index":fold.fold_index,
            "train_start_index":warmup_bars,
            "train_end_index":fold.train_end_index,
            "oos_start_index":fold.oos_start_index,
            "oos_end_index":fold.oos_end_index,
            "candidates":score_summaries,
            "selected_id":selected_id,
            "selected_train_hash":selected_train.hash,
            "selected_oos_hash":selected_oos.hash,
            "selected_train_summary":selected_train.summary,
            "selected_oos_summary":selected_oos.summary,
            "buy_hold_oos_hash":buy_hold.hash,
            "buy_hold_oos_summary":buy_hold.summary,
            "cash_oos_return_fraction":0.0,
            "stress":stress_summary,
            "selection_basis":"train_net_pnl_desc_drawdown_asc_id_asc",
            "selection_uses_holdout":false,
        }));
        fold_evidence.push(json!({
            "fold_index":fold.fold_index,
            "selected_id":selected_id,
            "selected_train":selected_train,
            "selected_oos":selected_oos,
            "buy_hold_oos":buy_hold,
            "stress":stress_evidence,
        }));
    }
    let quote_currency = primary
        .instrument
        .rsplit_once('-')
        .map(|(_, quote)| quote)
        .ok_or("PORTFOLIO_VALIDATION_QUOTE_CURRENCY_INVALID")?;
    Ok(ValidationComputed {
        summary: json!({
            "schema":"okx.research.spot-portfolio-validation-computed/v1",
            "primary":portfolio_backtest::source_manifest(primary, &pair.primary),
            "secondary":portfolio_backtest::source_manifest(secondary, &pair.secondary),
            "quote_currency":quote_currency,
            "warmup_bars":warmup_bars,
            "folds":fold_summaries,
            "fold_count":fold_plan.len(),
            "candidate_count":variants.len(),
            "tested_candidate_count":variants.len(),
            "positive_oos_folds":positive_oos_folds,
            "beat_buy_hold_folds":beat_buy_hold_folds,
            "mode":"expanding_walk_forward",
            "train_selection":"prefix_only",
            "fold_capital":"independent_10000_quote_each",
            "statistical_significance":"not_evaluated",
            "historical_publication_verified":false,
            "side_effects":"none",
            "trading_authority":false,
        }),
        fold_evidence,
    })
}

impl AnalyticsService {
    pub(super) async fn execute_portfolio_validation(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let store = self.artifacts.clone();
        let producer = self.producer.clone();
        self.cpu
            .run(cancel, move |token| {
                let cancelled = || token.load(Ordering::Acquire);
                let computed = recompute(&store, &request, cancelled)?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let mut fold_artifacts = Vec::with_capacity(computed.fold_evidence.len());
                for fold in &computed.fold_evidence {
                    if cancelled() {
                        return Err("CANCELLED".into());
                    }
                    fold_artifacts.push(store.publish_evidence(fold).map_err(|e| e.to_string())?.0);
                }
                store
                    .publish_evidence(&json!({
                        "kind":"portfolio_validation",
                        "schema":ROOT_SCHEMA,
                        "producer":producer,
                        "request":request,
                        "primary":computed.summary["primary"],
                        "secondary":computed.summary["secondary"],
                        "computed":computed.summary,
                        "fold_artifacts":fold_artifacts,
                        "data_mode":"counterfactual",
                        "historical_publication_verified":false,
                        "semantic_reexecution_supported":true,
                        "trading_authority":false,
                        "side_effects":"none",
                    }))
                    .map_err(|e| e.to_string())
                    .map(|(id, _)| id)
            })
            .await
    }
}
