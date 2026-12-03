//! P1-C2: replay a single immutable, train-selected P1-C1 capital allocation
//! on later, distinct SHA-pinned two-SPOT periods. No target can provide a
//! graph, weights, execution rules, costs or a new selection instruction.
//! Source verification, jobs and bounded CPU/RAM remain in Research only.

use super::{
    AnalyticsService, cpu_executor, economic_basis::EconomicBasis, jobs, pair_sources,
    pinned_dataset, portfolio_backtest, portfolio_contracts::*, portfolio_validation,
    result::read_verified_result,
};
use okx_research::{ArtifactId, portfolio_replay};
use okx_research_protocol::analytics::{
    CompareResultRef, JointPinnedPort, PortfolioSignalWeights, PortfolioTransferTarget,
    PortfolioValidationSpec, ResearchRequest,
};
use okx_strategy_core::{
    joint_series::ClosedJoinPolicy,
    portfolio_validation::{PortfolioCandidateScore, selected_portfolio_index},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    str::FromStr,
    sync::{Arc, atomic::Ordering},
};

pub(super) const ROOT_SCHEMA: &str = "okx.research.spot-portfolio-anchor-transfer/v1";
const MAX_GRAPH_CELLS: u64 = 8_000_000;
const MAX_TARGET_BARS: usize = portfolio_replay::MAX_PORTFOLIO_BARS;
const MIN_SCORED_BARS: usize = 30;

#[derive(Clone)]
struct AnchorBinding {
    request: ResearchRequest,
    selected_id: String,
    last_fold_index: usize,
    weights: [PortfolioSignalWeights; 2],
    primary_basis: EconomicBasis,
    secondary_basis: EconomicBasis,
    root: Value,
}

pub(super) struct TransferComputed {
    pub anchor: TransferAnchor,
    pub summary: TransferSummary,
    pub target_evidence: Vec<TransferPeriodEvidence>,
}

fn bad_anchor() -> String {
    "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_INVALID".into()
}

fn bad_target() -> String {
    "PORTFOLIO_ANCHOR_TRANSFER_TARGET_INVALID".into()
}

fn exact(text: &Value) -> Result<&str, String> {
    let value = text.as_str().ok_or_else(bad_anchor)?;
    Decimal::from_str(value).map_err(|_| bad_anchor())?;
    Ok(value)
}

fn typed_anchor(
    service: &AnalyticsService,
    reference: &CompareResultRef,
) -> Result<AnchorBinding, String> {
    let job = service.jobs.get(&reference.job_id)?;
    if job.state != jobs::State::Completed
        || job.artifact.as_deref() != Some(reference.result_id.as_str())
    {
        return Err("PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_JOB_MISMATCH".into());
    }
    let root: Value = read_verified_result(&service.artifacts, &reference.result_id)?;
    if root["kind"] != "portfolio_validation"
        || root["schema"] != portfolio_validation::ROOT_SCHEMA
        || root["trading_authority"] != false
        || root["side_effects"] != "none"
        || root["historical_publication_verified"] != false
        || root["semantic_reexecution_supported"] != true
        || root["computed"]["train_selection"] != "prefix_only"
    {
        return Err(bad_anchor());
    }
    let request: ResearchRequest =
        serde_json::from_value(root["request"].clone()).map_err(|_| bad_anchor())?;
    request
        .validate_portfolio_backtest()
        .map_err(|_| bad_anchor())?;
    let ResearchRequest::PortfolioBacktest {
        primary,
        secondary,
        primary_weights,
        secondary_weights,
        validation: Some(PortfolioValidationSpec::ExpandingWalkForward { candidates, .. }),
        ..
    } = &request
    else {
        return Err(bad_anchor());
    };
    if root["primary"]["dataset_artifact"] != primary.artifact_id
        || root["secondary"]["dataset_artifact"] != secondary.artifact_id
        || root["primary"] != root["computed"]["primary"]
        || root["secondary"] != root["computed"]["secondary"]
    {
        return Err(bad_anchor());
    }
    let folds = root["computed"]["folds"]
        .as_array()
        .ok_or_else(bad_anchor)?;
    let leaves = root["fold_artifacts"].as_array().ok_or_else(bad_anchor)?;
    if !(2..=4).contains(&folds.len()) || leaves.len() != folds.len() {
        return Err(bad_anchor());
    }
    let last_fold_index = folds.len() - 1;
    let selected = &folds[last_fold_index];
    let selected_id = selected["selected_id"].as_str().ok_or_else(bad_anchor)?;
    let scores = selected["candidates"].as_array().ok_or_else(bad_anchor)?;
    if scores.len() != candidates.len() + 1 {
        return Err(bad_anchor());
    }
    let ranking = scores
        .iter()
        .map(|score| {
            Ok(PortfolioCandidateScore {
                id: score["id"].as_str().ok_or_else(bad_anchor)?,
                train_pnl_exact: exact(&score["train_net_pnl_exact"])?,
                train_max_drawdown_fraction: score["train_max_drawdown_fraction"]
                    .as_f64()
                    .filter(|v| v.is_finite())
                    .ok_or_else(bad_anchor)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let ranked = selected_portfolio_index(&ranking).map_err(|_| bad_anchor())?;
    if ranking[ranked].id != selected_id {
        return Err("PORTFOLIO_ANCHOR_TRANSFER_TRAIN_SELECTION_MISMATCH".into());
    }
    let weights = if selected_id == "base" {
        [*primary_weights, *secondary_weights]
    } else {
        let candidate = candidates
            .iter()
            .find(|item| item.id == selected_id)
            .ok_or_else(bad_anchor)?;
        [candidate.primary_weights, candidate.secondary_weights]
    };
    // Pre-SQL must inspect only the *small root* and SHA pointer syntax.
    // These full ledger leaves can each hold many thousands of rows; do not
    // materialize them before the heavy/RAM resource admission.
    for (index, leaf) in leaves.iter().enumerate() {
        let id = leaf.as_str().ok_or_else(bad_anchor)?;
        if id.len() != 71
            || !id.starts_with("sha256:")
            || !id[7..]
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || folds[index]["fold_index"] != index as u64
        {
            return Err(bad_anchor());
        }
    }
    let primary_basis = serde_json::from_value(root["primary"]["economic_basis"].clone())
        .map_err(|_| bad_anchor())?;
    let secondary_basis = serde_json::from_value(root["secondary"]["economic_basis"].clone())
        .map_err(|_| bad_anchor())?;
    Ok(AnchorBinding {
        request,
        selected_id: selected_id.to_owned(),
        last_fold_index,
        weights,
        primary_basis,
        secondary_basis,
        root,
    })
}

fn check_periods(
    binding: &AnchorBinding,
    targets: &[PortfolioTransferTarget],
) -> Result<Vec<usize>, String> {
    let ResearchRequest::PortfolioBacktest {
        primary,
        secondary,
        primary_graph,
        secondary_graph,
        validation:
            Some(PortfolioValidationSpec::ExpandingWalkForward {
                folds, candidates, ..
            }),
        ..
    } = &binding.request
    else {
        return Err(bad_anchor());
    };
    if !(2..=4).contains(&targets.len()) {
        return Err(bad_target());
    }
    let mut previous_end = primary.end_ms;
    let mut total_cells = 0_u64;
    let mut total_target_bars = 0_u64;
    let mut scored = Vec::with_capacity(targets.len());
    for target in targets {
        let (first, second) = (&target.primary, &target.secondary);
        if first.instrument != primary.instrument
            || second.instrument != secondary.instrument
            || first.timeframe_ms != primary.timeframe_ms
            || second.timeframe_ms != secondary.timeframe_ms
            || first.start_ms != second.start_ms
            || first.end_ms != second.end_ms
            || first.start_ms < previous_end
            || first.end_ms <= first.start_ms
            || first.timeframe_ms == 0
        {
            return Err("PORTFOLIO_ANCHOR_TRANSFER_CHRONOLOGY_OR_BASIS_MISMATCH".into());
        }
        let range = okx_analysis::time_series::ClosedRange::strict(
            first.start_ms,
            first.end_ms,
            first.timeframe_ms,
        )
        .map_err(|_| bad_target())?;
        let count = usize::try_from(range.expected_bars).map_err(|_| bad_target())?;
        total_target_bars = total_target_bars
            .checked_add(range.expected_bars)
            .ok_or("PORTFOLIO_ANCHOR_TRANSFER_WORK_LIMIT")?;
        if !(MIN_SCORED_BARS..=MAX_TARGET_BARS).contains(&count) {
            return Err("PORTFOLIO_ANCHOR_TRANSFER_TARGET_BARS_LIMIT".into());
        }
        let mut warmup = 0usize;
        for (index, (port, graph)) in [(first, primary_graph), (second, secondary_graph)]
            .into_iter()
            .enumerate()
        {
            let (needed, sources) = okx_research::graph_signal::preflight_graph_sources_closed(
                graph,
                range.expected_bars,
            )?;
            warmup = warmup.max(needed);
            total_cells = total_cells
                .checked_add(
                    range
                        .expected_bars
                        .checked_mul(graph.graph.steps.len() as u64)
                        .ok_or("PORTFOLIO_ANCHOR_TRANSFER_GRAPH_CELLS_LIMIT")?,
                )
                .ok_or("PORTFOLIO_ANCHOR_TRANSFER_GRAPH_CELLS_LIMIT")?;
            for source in sources {
                source.bind(&port.instrument, range, index)?;
            }
        }
        if warmup == 0 || count.saturating_sub(warmup) < MIN_SCORED_BARS {
            return Err("PORTFOLIO_ANCHOR_TRANSFER_INSUFFICIENT_SCORED_BARS".into());
        }
        scored.push(warmup);
        previous_end = first.end_ms;
    }
    if total_cells > MAX_GRAPH_CELLS {
        return Err("PORTFOLIO_ANCHOR_TRANSFER_GRAPH_CELLS_LIMIT".into());
    }
    // Bound a producer plus one full Export, including complete frozen
    // anchor candidate/fold replay and five independent target ledgers.
    // This is deliberately stricter than either action in isolation.
    let anchor_bars = (primary.end_ms - primary.start_ms) / primary.timeframe_ms;
    let work = anchor_bars
        .checked_mul(u64::from(*folds))
        .and_then(|n| n.checked_mul((candidates.len() + 1) as u64))
        .and_then(|n| n.checked_mul(4))
        .and_then(|n| {
            total_target_bars
                .checked_mul(10)
                .and_then(|target| n.checked_add(target))
        })
        .ok_or("PORTFOLIO_ANCHOR_TRANSFER_WORK_LIMIT")?;
    if work > 1_000_000 {
        return Err("PORTFOLIO_ANCHOR_TRANSFER_WORK_LIMIT".into());
    }
    Ok(scored)
}

fn expected(port: &JointPinnedPort) -> pinned_dataset::PinnedExpected<'_> {
    pinned_dataset::PinnedExpected {
        instrument: &port.instrument,
        timeframe_ms: port.timeframe_ms,
        start_ms: port.start_ms,
        end_ms: port.end_ms,
    }
}

impl AnalyticsService {
    /// Run before SQL admission: bind the job's immutable P1-C1 root and all
    /// source SHA pages, compile the inherited native graphs and prove every
    /// target follows the complete anchor period without overlap.
    pub(super) fn preflight_portfolio_anchor_transfer(
        &self,
        anchor: &CompareResultRef,
        targets: &[PortfolioTransferTarget],
    ) -> Result<(), String> {
        let binding = typed_anchor(self, anchor)?;
        check_periods(&binding, targets)?;
        let ResearchRequest::PortfolioBacktest {
            primary, secondary, ..
        } = &binding.request
        else {
            return Err(bad_anchor());
        };
        for (side, port, basis) in [
            ("primary", primary, &binding.primary_basis),
            ("secondary", secondary, &binding.secondary_basis),
        ] {
            let metadata = pinned_dataset::verify_pinned_dataset(
                &self.artifacts,
                &port.artifact_id,
                &expected(port),
            )?;
            if &metadata.economic_basis != basis
                || metadata.dataset_hash != binding.root[side]["dataset_hash"]
            {
                return Err("PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SOURCE_MISMATCH".into());
            }
        }
        for target in targets {
            for (port, basis) in [
                (&target.primary, &binding.primary_basis),
                (&target.secondary, &binding.secondary_basis),
            ] {
                let metadata = pinned_dataset::verify_pinned_dataset(
                    &self.artifacts,
                    &port.artifact_id,
                    &expected(port),
                )?;
                if &metadata.economic_basis != basis {
                    return Err("PORTFOLIO_ANCHOR_TRANSFER_ECONOMIC_BASIS_MISMATCH".into());
                }
            }
        }
        Ok(())
    }
}

fn fully_verified_anchor(
    service: &AnalyticsService,
    reference: &CompareResultRef,
    cancelled: &impl Fn() -> bool,
) -> Result<AnchorBinding, String> {
    let binding = typed_anchor(service, reference)?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    // Immutable SHA identity alone cannot prove the train-only winner:
    // rerun every anchor candidate, fold, selected OOS and inherited stress
    // against both original sources, exactly as full P1-C1 Export does.
    let recomputed =
        portfolio_validation::recompute(&service.artifacts, &binding.request, cancelled)?;
    let expected_summary: ValidationSummary =
        serde_json::from_value(binding.root["computed"].clone()).map_err(|_| bad_anchor())?;
    if recomputed.summary != expected_summary {
        return Err("PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SEMANTIC_MISMATCH".into());
    }
    let artifacts = binding.root["fold_artifacts"]
        .as_array()
        .ok_or_else(bad_anchor)?;
    if artifacts.len() != recomputed.fold_evidence.len() {
        return Err(bad_anchor());
    }
    for (id, expected) in artifacts.iter().zip(&recomputed.fold_evidence) {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let saved: ValidationFoldEvidence =
            read_verified_result(&service.artifacts, id.as_str().ok_or_else(bad_anchor)?)?;
        if &saved != expected {
            return Err("PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SEMANTIC_MISMATCH".into());
        }
    }
    drop(recomputed);
    Ok(binding)
}

/// Used by the producer and later by full Export, each under Research's
/// existing heavy + shared-memory resource gate. `anchor` is never a mutable
/// strategy: only its last fold's *train-selected* candidate is transferred.
pub(super) fn recompute_transfer(
    service: &AnalyticsService,
    request: &ResearchRequest,
    cancelled: impl Fn() -> bool,
) -> Result<TransferComputed, String> {
    let ResearchRequest::PortfolioAnchorTransfer {
        anchor, targets, ..
    } = request
    else {
        return Err("PORTFOLIO_ANCHOR_TRANSFER_REQUEST_KIND_MISMATCH".into());
    };
    request.validate_portfolio_anchor_transfer()?;
    let binding = fully_verified_anchor(service, anchor, &cancelled)?;
    let warmups = check_periods(&binding, targets)?;
    let ResearchRequest::PortfolioBacktest {
        primary_graph,
        secondary_graph,
        rules,
        costs,
        primary,
        ..
    } = &binding.request
    else {
        return Err(bad_anchor());
    };
    let replay_rules = portfolio_replay::PortfolioReplayRules {
        primary_lot_size: rules.primary_lot_size.clone(),
        secondary_lot_size: rules.secondary_lot_size.clone(),
        min_notional_quote: rules.min_notional_quote.clone(),
    };
    let mut periods = Vec::with_capacity(targets.len());
    let mut evidence = Vec::with_capacity(targets.len());
    let mut positive_periods = 0usize;
    let mut beat_buy_hold_periods = 0usize;
    for (index, (target, &warmup)) in targets.iter().zip(&warmups).enumerate() {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let pair = pair_sources::load_pinned_spot_pair(
            &service.artifacts,
            &target.primary,
            &target.secondary,
            &cancelled,
            pair_sources::PairStudyKind::JointGraph,
        )?;
        if pair.primary_range != pair.secondary_range
            || pair.primary.bars.len() != pair.secondary.bars.len()
        {
            return Err("PORTFOLIO_ANCHOR_TRANSFER_EXACT_GRID_REQUIRED".into());
        }
        let count = pair.primary.bars.len();
        if count > MAX_TARGET_BARS || count.saturating_sub(warmup) < MIN_SCORED_BARS {
            return Err("PORTFOLIO_ANCHOR_TRANSFER_TARGET_BARS_MISMATCH".into());
        }
        for (source, basis) in [
            (&pair.primary, &binding.primary_basis),
            (&pair.secondary, &binding.secondary_basis),
        ] {
            if &source.metadata.economic_basis != basis {
                return Err("PORTFOLIO_ANCHOR_TRANSFER_ECONOMIC_BASIS_MISMATCH".into());
            }
        }
        let first = pair.primary.bars.as_ref().as_slice();
        let second = pair.secondary.bars.as_ref().as_slice();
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
        if native.rows.len() != count {
            return Err("PORTFOLIO_ANCHOR_TRANSFER_GRAPH_COUNT_MISMATCH".into());
        }
        let signals = native
            .rows
            .into_iter()
            .map(|row| {
                Ok((
                    row.primary_signal
                        .map(portfolio_backtest::checked_signal)
                        .transpose()?,
                    row.secondary_signal
                        .map(portfolio_backtest::checked_signal)
                        .transpose()?,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let frozen_targets =
            portfolio_validation::generated_targets(&signals, binding.weights, warmup, &cancelled)?;
        let selected = portfolio_validation::replay_window(
            first,
            second,
            &frozen_targets,
            &replay_rules,
            primary.timeframe_ms,
            warmup,
            count,
            costs.taker_fee_bps,
            costs.slippage_bps,
            &cancelled,
        )?;
        let mut hold = vec![portfolio_replay::PortfolioTargetExposure::NoTrade; count];
        hold[warmup - 1] = portfolio_replay::PortfolioTargetExposure::SetWeights {
            primary_bps: 5000,
            secondary_bps: 5000,
        };
        let buy_hold = portfolio_validation::replay_window(
            first,
            second,
            &hold,
            &replay_rules,
            primary.timeframe_ms,
            warmup,
            count,
            costs.taker_fee_bps,
            costs.slippage_bps,
            &cancelled,
        )?;
        if Decimal::from_str(&selected.summary.net_pnl_exact)
            .map_err(|_| "PORTFOLIO_ANCHOR_TRANSFER_EXACT_PNL_INVALID")?
            > Decimal::ZERO
        {
            positive_periods += 1;
        }
        if Decimal::from_str(&selected.summary.net_pnl_exact)
            .map_err(|_| "PORTFOLIO_ANCHOR_TRANSFER_EXACT_PNL_INVALID")?
            > Decimal::from_str(&buy_hold.summary.net_pnl_exact)
                .map_err(|_| "PORTFOLIO_ANCHOR_TRANSFER_EXACT_PNL_INVALID")?
        {
            beat_buy_hold_periods += 1;
        }
        let scenarios = [
            ("fee_plus_5", costs.taker_fee_bps + 5.0, costs.slippage_bps),
            ("slip_plus_5", costs.taker_fee_bps, costs.slippage_bps + 5.0),
            (
                "joint_plus_10",
                costs.taker_fee_bps + 10.0,
                costs.slippage_bps + 10.0,
            ),
        ];
        let mut scenario_evidence = Vec::with_capacity(3);
        let mut scenario_summaries = Vec::with_capacity(3);
        for (id, taker_fee_bps, slippage_bps) in scenarios {
            let stress = portfolio_validation::replay_window(
                first,
                second,
                &frozen_targets,
                &replay_rules,
                primary.timeframe_ms,
                warmup,
                count,
                taker_fee_bps,
                slippage_bps,
                &cancelled,
            )?;
            scenario_summaries.push(StressSummary {
                id: id.into(),
                taker_fee_bps,
                slippage_bps,
                oos_summary: stress.summary.clone(),
                oos_hash: stress.hash.clone(),
            });
            scenario_evidence.push(StressEvidence {
                id: id.into(),
                result: stress,
            });
        }
        periods.push(TransferPeriodSummary {
            index,
            primary: super::pair_sources::PinnedPortEvidence::new(&target.primary, &pair.primary)?,
            secondary: super::pair_sources::PinnedPortEvidence::new(
                &target.secondary,
                &pair.secondary,
            )?,
            start_ms: target.primary.start_ms,
            end_ms: target.primary.end_ms,
            raw_bars: count,
            score_start_index: warmup,
            score_end_index: count,
            scored_bars: count - warmup,
            selected_id: binding.selected_id.clone(),
            selected_hash: selected.hash.clone(),
            selected_summary: selected.summary.clone(),
            buy_hold_hash: buy_hold.hash.clone(),
            buy_hold_summary: buy_hold.summary.clone(),
            cash_return_fraction: 0.0,
            stress: scenario_summaries,
            local_selection_performed: false,
            initial_capital_quote: "10000".into(),
        });
        evidence.push(TransferPeriodEvidence {
            index,
            selected_id: binding.selected_id.clone(),
            selected,
            buy_hold,
            stress: scenario_evidence,
        });
    }
    let anchor_data = TransferAnchor {
        job_id: anchor.job_id.clone(),
        result_id: ArtifactId::try_from(anchor.result_id.as_str()).map_err(|_| bad_anchor())?,
        last_fold_index: binding.last_fold_index,
        selected_id: binding.selected_id.clone(),
        primary_weights: binding.weights[0],
        secondary_weights: binding.weights[1],
        anchor_dataset_end_ms: primary.end_ms,
        selection_basis: "last_fold_train_only".into(),
    };
    Ok(TransferComputed {
        anchor: anchor_data,
        summary: TransferSummary {
            schema: "okx.research.spot-portfolio-anchor-transfer-computed/v1".into(),
            quote_currency: primary
                .instrument
                .rsplit_once('-')
                .ok_or("PORTFOLIO_ANCHOR_TRANSFER_QUOTE_INVALID")?
                .1
                .into(),
            target_count: periods.len(),
            targets: periods,
            positive_target_periods: positive_periods,
            beat_buy_hold_target_periods: beat_buy_hold_periods,
            selection: "frozen_last_anchor_train_winner".into(),
            target_selection_performed: false,
            target_period_capital: "independent_10000_quote_each".into(),
            compounded_nav: (),
            pooled_statistical_significance: false,
            target_durations: "reported_individually_not_normalized".into(),
            historical_publication_verified: false,
            trading_authority: false,
            side_effects: "none".into(),
        },
        target_evidence: evidence,
    })
}

impl AnalyticsService {
    pub(super) async fn execute_portfolio_anchor_transfer(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let service = self.clone();
        self.cpu
            .run(cancel, move |token| {
                let cancelled = || token.load(Ordering::Acquire);
                let result = recompute_transfer(&service, &request, cancelled)?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let mut target_artifacts = Vec::with_capacity(result.target_evidence.len());
                for leaf in &result.target_evidence {
                    if cancelled() {
                        return Err("CANCELLED".into());
                    }
                    target_artifacts.push(
                        service
                            .artifacts
                            .publish_evidence(leaf)
                            .map_err(|error| error.to_string())?
                            .0,
                    );
                }
                service
                    .artifacts
                    .publish_evidence(&json!({
                        "kind":"portfolio_anchor_transfer",
                        "schema":ROOT_SCHEMA,
                        "producer":service.producer,
                        "request":request,
                        "anchor":result.anchor,
                        "computed":result.summary,
                        "target_artifacts":target_artifacts,
                        "data_mode":"counterfactual",
                        "historical_publication_verified":false,
                        "semantic_reexecution_supported":true,
                        "trading_authority":false,"side_effects":"none",
                    }))
                    .map_err(|error| error.to_string())
                    .map(|(id, _)| id)
            })
            .await
    }
}
