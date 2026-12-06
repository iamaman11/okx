//! P1-B1: one immutable, two-SPOT counterfactual portfolio with shared cash.
//!
//! The existing causal graph stream supplies two independently verified
//! closed-bar signals. The Research-only replay kernel owns the single money
//! ledger; this adapter owns admission, immutable inputs, jobs and evidence.
//! Neither the trading Engine nor any public venue endpoint is reachable.

use super::{
    AnalyticsService, cpu_executor, cursor,
    named_portfolio::{self, NamedPortfolioJobInput, PortfolioDecisionProof},
    pair_sources::{self, PinnedPortEvidence},
    portfolio_contracts::*,
    result::read_bounded_evidence,
    result_integrity,
};
use okx_research::portfolio_replay::{
    PORTFOLIO_REPLAY_VERSION, PortfolioReplayResult, PortfolioReplaySummary,
};
use okx_research::{
    ArtifactId, ResearchArtifactStore, portfolio_replay, strategy_registry as replay,
};
use okx_research_protocol::analytics::{
    JointBooleanGate, JointGatePortfolioTargets, PortfolioSignalWeights, ResearchRequest,
    ResearchResultView, TargetExposureV1,
};
use okx_research_protocol::research_ipc::ResearchSha256Ref;
use okx_strategy_core::{joint_series::ClosedJoinPolicy, stream::ClosedBar};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

pub(super) const ROOT_SCHEMA: &str = "okx.research.spot-portfolio/v1";
const BAD_ROOT: &str = "PORTFOLIO_RESULT_MANIFEST_INVALID";
const MAX_BARS: usize = 8192;
pub(super) const MAX_PAGE: usize = 20;

pub(super) struct ComputedPortfolio {
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) train: PortfolioReplayResult,
    pub(super) oos: PortfolioReplayResult,
    pub(super) train_buy_hold: PortfolioReplayResult,
    pub(super) oos_buy_hold: PortfolioReplayResult,
    pub(super) train_achieved_weights: AchievedWeights,
    pub(super) oos_achieved_weights: AchievedWeights,
    pub(super) split_index: usize,
    pub(super) warmup_bars: usize,
    pub(super) known_decisions: usize,
    pub(super) unknown_decisions: usize,
    pub(super) no_trade_decisions: usize,
    /// D1-only bounded source -> gate -> target proof. Legacy B1 never
    /// publishes this field or changes its original artifact identity.
    pub(super) gate_decisions: Option<Vec<GateDecision>>,
    decision_proof: Option<PortfolioDecisionProof>,
}

/// Only signal-to-target conversion varies between the original P1-B1
/// independent allocation and the P1-D1 joint-gate allocation. Both routes
/// share source verification, causal graph evaluation, next-open Decimal
/// money ledger, OOS split, baseline and immutable evidence computation.
#[derive(Clone, Copy)]
enum Allocation<'a> {
    Independent {
        primary_weights: &'a PortfolioSignalWeights,
        secondary_weights: &'a PortfolioSignalWeights,
    },
    JointGate {
        targets: &'a JointGatePortfolioTargets,
    },
}

pub(super) fn checked_closed_bars(bars: &[replay::Bar]) -> Result<Vec<ClosedBar>, String> {
    bars.iter()
        .map(|bar| {
            Ok(ClosedBar {
                timestamp_ms: i64::try_from(bar.time)
                    .map_err(|_| "PORTFOLIO_TIMESTAMP_OVERFLOW")?,
                open: Some(bar.open),
                high: Some(bar.high),
                low: Some(bar.low),
                close: Some(bar.close),
                volume: Some(bar.volume),
            })
        })
        .collect()
}

pub(super) fn checked_signal(signal: f64) -> Result<i8, String> {
    match signal {
        1.0 => Ok(1),
        0.0 => Ok(0),
        _ => Err("PORTFOLIO_INVALID_GRAPH_SIGNAL".into()),
    }
}

/// The public typed intent belongs to Strategy Core / Protocol. The pure
/// financial kernel intentionally cannot depend on either of those crates;
/// only this Research boundary translates the already checked decision.
fn ledger_target(target: TargetExposureV1) -> portfolio_replay::PortfolioTargetExposure {
    match target {
        TargetExposureV1::SetWeights {
            primary_bps,
            secondary_bps,
        } => portfolio_replay::PortfolioTargetExposure::SetWeights {
            primary_bps,
            secondary_bps,
        },
        TargetExposureV1::NoTrade {} => portfolio_replay::PortfolioTargetExposure::NoTrade,
        TargetExposureV1::Unknown { reason } => {
            portfolio_replay::PortfolioTargetExposure::Unknown { reason }
        }
    }
}

/// Presentation only; exact cash/base/NAV remain in each Rust Decimal ledger.
/// These achieved shares make rounding and minimum-notional effects visible.
fn achieved_weights(
    summary: &PortfolioReplaySummary,
    marks: [f64; 2],
) -> Result<AchievedWeights, String> {
    let value = |exact: &str| -> Result<f64, String> {
        let number = exact
            .parse::<f64>()
            .map_err(|_| "PORTFOLIO_EXACT_SUMMARY_INVALID")?;
        if !number.is_finite() || number < 0.0 {
            return Err("PORTFOLIO_EXACT_SUMMARY_INVALID".into());
        }
        Ok(number)
    };
    let nav = value(&summary.final_nav_exact)?;
    if nav <= 0.0 {
        return Err("PORTFOLIO_NAV_INVALID".into());
    }
    let primary = value(&summary.final_primary_base_exact)? * marks[0] / nav;
    let secondary = value(&summary.final_secondary_base_exact)? * marks[1] / nav;
    let cash = value(&summary.final_cash_exact)? / nav;
    if [primary, secondary, cash]
        .iter()
        .any(|weight| !weight.is_finite())
        || (primary + secondary + cash - 1.0).abs() > 1e-10
    {
        return Err("PORTFOLIO_ACHIEVED_WEIGHTS_MISMATCH".into());
    }
    Ok(AchievedWeights {
        primary_fraction: primary,
        secondary_fraction: secondary,
        cash_fraction: cash,
        basis: "final_closed_bar_mark_to_market".into(),
    })
}

pub(super) fn compute(
    store: &ResearchArtifactStore,
    request: &ResearchRequest,
    cancelled: impl Fn() -> bool,
) -> Result<ComputedPortfolio, String> {
    compute_with_proof(store, request, cancelled, false)
}

fn compute_with_proof(
    store: &ResearchArtifactStore,
    request: &ResearchRequest,
    cancelled: impl Fn() -> bool,
    prove_targets: bool,
) -> Result<ComputedPortfolio, String> {
    let (primary, secondary, primary_graph, secondary_graph, allocation, gate, rules, costs) =
        match request {
            ResearchRequest::PortfolioBacktest {
                primary,
                secondary,
                primary_graph,
                secondary_graph,
                primary_weights,
                secondary_weights,
                rules,
                costs,
                ..
            } => {
                request.validate_portfolio_backtest()?;
                (
                    primary,
                    secondary,
                    primary_graph,
                    secondary_graph,
                    Allocation::Independent {
                        primary_weights,
                        secondary_weights,
                    },
                    okx_strategy_core::query_plan::SeriesOp::And,
                    rules,
                    costs,
                )
            }
            ResearchRequest::JointGatePortfolioBacktest {
                primary,
                secondary,
                primary_graph,
                secondary_graph,
                gate,
                targets,
                rules,
                costs,
                ..
            } => {
                request.validate_joint_gate_portfolio_backtest()?;
                let op = match gate {
                    JointBooleanGate::And => okx_strategy_core::query_plan::SeriesOp::And,
                    JointBooleanGate::Or => okx_strategy_core::query_plan::SeriesOp::Or,
                };
                (
                    primary,
                    secondary,
                    primary_graph,
                    secondary_graph,
                    Allocation::JointGate { targets },
                    op,
                    rules,
                    costs,
                )
            }
            _ => return Err("PORTFOLIO_REQUEST_KIND_MISMATCH".into()),
        };
    // Check the causal graph capabilities, warmup and scoring split using
    // the already validated declared range BEFORE any SHA/page read. This
    // also holds during Export, even if an archived root is malformed.
    let declared = usize::try_from((primary.end_ms - primary.start_ms) / primary.timeframe_ms)
        .map_err(|_| "PORTFOLIO_BARS_LIMIT")?;
    let range = okx_analysis::time_series::ClosedRange::strict(
        primary.start_ms,
        primary.end_ms,
        primary.timeframe_ms,
    )
    .map_err(|_| "PORTFOLIO_RANGE_INVALID")?;
    let mut warmup_bars = 0;
    let mut total_cells = 0_u64;
    for (index, (port, graph)) in [(primary, primary_graph), (secondary, secondary_graph)]
        .into_iter()
        .enumerate()
    {
        let (needed, sources) =
            okx_research::graph_signal::preflight_graph_sources_closed(graph, range.expected_bars)?;
        warmup_bars = warmup_bars.max(needed);
        total_cells = total_cells
            .checked_add(
                range
                    .expected_bars
                    .checked_mul(graph.graph.steps.len() as u64)
                    .ok_or("PORTFOLIO_GRAPH_CELLS_LIMIT")?,
            )
            .ok_or("PORTFOLIO_GRAPH_CELLS_LIMIT")?;
        for source in sources {
            source.bind(&port.instrument, range, index)?;
        }
    }
    if total_cells > 8_000_000 {
        return Err("PORTFOLIO_GRAPH_CELLS_LIMIT".into());
    }
    let policy = replay::graph_oos_policy(declared, warmup_bars)?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let checked = pair_sources::load_pinned_spot_pair(
        store,
        primary,
        secondary,
        &cancelled,
        pair_sources::PairStudyKind::Portfolio,
    )?;
    if checked.primary_range != checked.secondary_range
        || checked.primary.bars.len() != checked.secondary.bars.len()
    {
        return Err("PORTFOLIO_EXACT_GRID_REQUIRED".into());
    }
    let count = checked.primary.bars.len();
    if count > MAX_BARS || count == 0 {
        return Err("PORTFOLIO_BARS_LIMIT:8192".into());
    }
    if count != declared {
        return Err("PORTFOLIO_DATASET_COUNT_MISMATCH".into());
    }
    let decisions = okx_research::joint_graph::evaluate_joint_graph(
        checked.primary_range,
        &checked_closed_bars(&checked.primary.bars)?,
        primary_graph,
        checked.secondary_range,
        &checked_closed_bars(&checked.secondary.bars)?,
        secondary_graph,
        ClosedJoinPolicy::ExactClosed,
        gate,
    )?;
    if decisions.rows.len() != count {
        return Err("PORTFOLIO_GRAPH_DECISION_COUNT_MISMATCH".into());
    }
    let mut targets = Vec::with_capacity(count);
    let mut gate_decisions =
        matches!(allocation, Allocation::JointGate { .. }).then(|| Vec::with_capacity(count));
    let (mut known_decisions, mut unknown_decisions, mut no_trade_decisions) =
        (0usize, 0usize, 0usize);
    for (index, row) in decisions.rows.iter().enumerate() {
        if index.is_multiple_of(1024) && cancelled() {
            return Err("CANCELLED".into());
        }
        // Before sufficient native closed-bar warmup there is deliberately
        // no trade intent. AFTER warmup, a missing/null observation is
        // Unknown (not a false signal and not automatic cash liquidation).
        let target = if index + 1 < warmup_bars {
            TargetExposureV1::NoTrade {}
        } else {
            match allocation {
                Allocation::Independent {
                    primary_weights,
                    secondary_weights,
                } => okx_strategy_core::target_exposure::exposure_from_signals(
                    row.primary_signal.map(checked_signal).transpose()?,
                    row.secondary_signal.map(checked_signal).transpose()?,
                    *primary_weights,
                    *secondary_weights,
                )?,
                Allocation::JointGate { targets } => {
                    match row.combined_signal.map(checked_signal).transpose()? {
                        Some(value) => {
                            let weights = if value == 1 {
                                targets.on_true
                            } else {
                                targets.on_false
                            };
                            TargetExposureV1::SetWeights {
                                primary_bps: weights.primary_bps,
                                secondary_bps: weights.secondary_bps,
                            }
                        }
                        None => TargetExposureV1::Unknown {
                            reason: "joint_gate_signal_unknown".into(),
                        },
                    }
                }
            }
        };
        match &target {
            TargetExposureV1::SetWeights { .. } => known_decisions += 1,
            TargetExposureV1::NoTrade {} => no_trade_decisions += 1,
            TargetExposureV1::Unknown { .. } => unknown_decisions += 1,
        }
        if let Some(rows) = &mut gate_decisions {
            rows.push(GateDecision {
                closed_ms: row.closed_ms,
                primary_signal: row.primary_signal,
                secondary_signal: row.secondary_signal,
                combined_signal: row.combined_signal,
                target: target.clone(),
            });
        }
        targets.push(ledger_target(target));
    }
    let decision_proof = prove_targets
        .then(|| PortfolioDecisionProof::from_targets(&targets))
        .transpose()?;
    let replay_rules = portfolio_replay::PortfolioReplayRules {
        primary_lot_size: rules.primary_lot_size.clone(),
        secondary_lot_size: rules.secondary_lot_size.clone(),
        min_notional_quote: rules.min_notional_quote.clone(),
    };
    let first = checked.primary.bars.as_ref().as_slice();
    let second = checked.secondary.bars.as_ref().as_slice();
    let train = portfolio_replay::replay_portfolio(
        first,
        second,
        &targets,
        &replay_rules,
        costs.taker_fee_bps,
        costs.slippage_bps,
        primary.timeframe_ms,
        warmup_bars,
        policy.split_index,
        &cancelled,
    )?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let oos = portfolio_replay::replay_portfolio(
        first,
        second,
        &targets,
        &replay_rules,
        costs.taker_fee_bps,
        costs.slippage_bps,
        primary.timeframe_ms,
        policy.split_index,
        count,
        &cancelled,
    )?;
    // Comparable, data-independent baseline: 50/50 of the two named SPOT
    // assets, bought exactly once at each window's first eligible next open,
    // then held. This baseline shares fees, slippage and lot constraints.
    // It neither looks at OOS returns nor selects weights from OOS signals.
    let buy_hold = |start: usize, end: usize| -> Result<PortfolioReplayResult, String> {
        let mut fixed = (0..count)
            .map(|_| portfolio_replay::PortfolioTargetExposure::NoTrade)
            .collect::<Vec<_>>();
        fixed[start - 1] = portfolio_replay::PortfolioTargetExposure::SetWeights {
            primary_bps: 5_000,
            secondary_bps: 5_000,
        };
        portfolio_replay::replay_portfolio(
            first,
            second,
            &fixed,
            &replay_rules,
            costs.taker_fee_bps,
            costs.slippage_bps,
            primary.timeframe_ms,
            start,
            end,
            &cancelled,
        )
    };
    let train_buy_hold = buy_hold(warmup_bars, policy.split_index)?;
    let oos_buy_hold = buy_hold(policy.split_index, count)?;
    let train_achieved_weights = achieved_weights(
        &train.summary,
        [
            first[policy.split_index - 1].close,
            second[policy.split_index - 1].close,
        ],
    )?;
    let oos_achieved_weights = achieved_weights(
        &oos.summary,
        [first[count - 1].close, second[count - 1].close],
    )?;
    Ok(ComputedPortfolio {
        primary: PinnedPortEvidence::new(primary, &checked.primary)?,
        secondary: PinnedPortEvidence::new(secondary, &checked.secondary)?,
        train,
        oos,
        train_buy_hold,
        oos_buy_hold,
        train_achieved_weights,
        oos_achieved_weights,
        split_index: policy.split_index,
        warmup_bars,
        known_decisions,
        unknown_decisions,
        no_trade_decisions,
        gate_decisions,
        decision_proof,
    })
}

impl ComputedPortfolio {
    pub(super) fn manifest(
        &self,
        request: ResearchRequest,
        producer: Option<crate::producer::Producer>,
        train_result_artifact: String,
        oos_result_artifact: String,
    ) -> Result<PortfolioRoot, String> {
        let (kind, schema) = match &request {
            ResearchRequest::PortfolioBacktest { .. } => {
                (PortfolioKind::PortfolioBacktest, ROOT_SCHEMA)
            }
            ResearchRequest::JointGatePortfolioBacktest { .. } => (
                PortfolioKind::JointGatePortfolioBacktest,
                super::portfolio_joint_gate::ROOT_SCHEMA,
            ),
            _ => return Err(BAD_ROOT.into()),
        };
        let hash = |value: &str| ResearchSha256Ref::new(value.to_owned()).map_err(str::to_owned);
        Ok(PortfolioRoot {
            kind,
            schema: schema.into(),
            producer,
            operation_revisions: Some(portfolio_revisions(&request)?),
            request,
            primary: self.primary.clone(),
            secondary: self.secondary.clone(),
            split_index: self.split_index,
            warmup_bars: self.warmup_bars,
            known_decisions: self.known_decisions,
            unknown_decisions: self.unknown_decisions,
            no_trade_decisions: self.no_trade_decisions,
            train_result_artifact: ArtifactId::try_from(train_result_artifact)
                .map_err(|_| BAD_ROOT)?,
            oos_result_artifact: ArtifactId::try_from(oos_result_artifact).map_err(|_| BAD_ROOT)?,
            train_summary: self.train.summary.clone(),
            oos_summary: self.oos.summary.clone(),
            train_hash: hash(&self.train.hash)?,
            oos_hash: hash(&self.oos.hash)?,
            train_achieved_weights: self.train_achieved_weights.clone(),
            oos_achieved_weights: self.oos_achieved_weights.clone(),
            baselines: PortfolioBaselines {
                all_cash: CashBaseline {
                    train_return_fraction: 0.0,
                    oos_return_fraction: 0.0,
                },
                equal_weight_50_50_buy_and_hold: BuyHoldBaseline {
                    train: self.train_buy_hold.summary.clone(),
                    oos: self.oos_buy_hold.summary.clone(),
                    train_hash: hash(&self.train_buy_hold.hash)?,
                    oos_hash: hash(&self.oos_buy_hold.hash)?,
                },
            },
            data_mode: "counterfactual".into(),
            historical_publication_verified: false,
            semantic_reexecution_supported: true,
            selection_uses_holdout: false,
            trading_authority: false,
            side_effects: "none".into(),
            gate_provenance: None,
            gate_decisions_artifact: None,
            gate_decisions_count: None,
            named_portfolio_evidence: None,
        })
    }

    pub(super) fn matches_replay(
        &self,
        root: &PortfolioRoot,
        train: &PortfolioReplayResult,
        oos: &PortfolioReplayResult,
    ) -> bool {
        let baseline = &root.baselines.equal_weight_50_50_buy_and_hold;
        self.primary == root.primary
            && self.secondary == root.secondary
            && &self.train == train
            && &self.oos == oos
            && self.train_achieved_weights == root.train_achieved_weights
            && self.oos_achieved_weights == root.oos_achieved_weights
            && self.train_buy_hold.summary == baseline.train
            && self.oos_buy_hold.summary == baseline.oos
            && self.train_buy_hold.hash == baseline.train_hash.as_str()
            && self.oos_buy_hold.hash == baseline.oos_hash.as_str()
            && self.split_index == root.split_index
            && self.warmup_bars == root.warmup_bars
            && self.known_decisions == root.known_decisions
            && self.unknown_decisions == root.unknown_decisions
            && self.no_trade_decisions == root.no_trade_decisions
    }
}

impl AnalyticsService {
    pub(super) async fn execute_portfolio_backtest(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
        named: Option<NamedPortfolioJobInput>,
    ) -> Result<String, String> {
        let store = self.artifacts.clone();
        let producer = self.producer.clone();
        self.cpu
            .run(cancel, move |token| {
                let cancelled = || token.load(Ordering::Acquire);
                let result = compute_with_proof(&store, &request, cancelled, named.is_some())?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let train_artifact = store
                    .publish_evidence(&result.train)
                    .map_err(|e| e.to_string())?
                    .0;
                let oos_artifact = store
                    .publish_evidence(&result.oos)
                    .map_err(|e| e.to_string())?
                    .0;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let mut root = result.manifest(request, producer, train_artifact, oos_artifact)?;
                if let Some(named) = named {
                    let decisions = result
                        .decision_proof
                        .ok_or("NAMED_PORTFOLIO_TARGET_PROOF_MISSING")?;
                    root.named_portfolio_evidence = Some(named.evidence(&root, decisions)?);
                }
                root.validate()?;
                store
                    .publish_evidence(&root)
                    .map_err(|e| e.to_string())
                    .map(|(id, _)| id)
            })
            .await
    }
}

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Train,
    Oos,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Self::Train => "train",
            Self::Oos => "oos",
        }
    }
}

pub(super) fn checked_leaf(
    store: &ResearchArtifactStore,
    root: &PortfolioRoot,
    phase: Phase,
) -> Result<PortfolioReplayResult, String> {
    let count =
        usize::try_from((root.primary.end_ms - root.primary.start_ms) / root.primary.timeframe_ms)
            .map_err(|_| BAD_ROOT)?;
    let (id, summary, hash, start, end) = match phase {
        Phase::Train => (
            &root.train_result_artifact,
            &root.train_summary,
            &root.train_hash,
            root.warmup_bars,
            root.split_index,
        ),
        Phase::Oos => (
            &root.oos_result_artifact,
            &root.oos_summary,
            &root.oos_hash,
            root.split_index,
            count,
        ),
    };
    let leaf: PortfolioReplayResult = read_bounded_evidence(store, id)?;
    let scored = end.checked_sub(start).ok_or(BAD_ROOT)?;
    if &leaf.summary != summary
        || leaf.hash != hash.as_str()
        || leaf.code_version != PORTFOLIO_REPLAY_VERSION
        || leaf.score_start != start
        || leaf.score_end != end
        || leaf.trades.len() != summary.trades
        || leaf.equity.len() != scored
        || leaf.trades.len() > scored.saturating_mul(2)
    {
        return Err("PORTFOLIO_RESULT_ECONOMIC_MISMATCH".into());
    }
    Ok(leaf)
}

/// Serialize only the requested page. Both owners share the native ledger rows
/// and the same closed-bar lookup for optional gate decisions.
pub(super) fn paged_rows(
    train: &PortfolioReplayResult,
    oos: &PortfolioReplayResult,
    view: ResearchResultView,
    offset: usize,
    limit: usize,
    trace: Option<&[GateDecision]>,
) -> Result<(Vec<Value>, usize), String> {
    let length = |value: &PortfolioReplayResult| match view {
        ResearchResultView::Trades => Ok(value.trades.len()),
        ResearchResultView::Equity => Ok(value.equity.len()),
        _ => Err("PORTFOLIO_RESULT_VIEW_UNSUPPORTED"),
    };
    let train_len = length(train)?;
    let total = train_len.checked_add(length(oos)?).ok_or(BAD_ROOT)?;
    if total > 2 * MAX_BARS * 2 {
        return Err("PORTFOLIO_RESULT_ROWS_LIMIT".into());
    }
    if offset > total {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let mut rows = Vec::new();
    for position in offset..offset.saturating_add(limit.min(MAX_PAGE)).min(total) {
        let (phase, value, index) = if position < train_len {
            (Phase::Train, train, position)
        } else {
            (Phase::Oos, oos, position - train_len)
        };
        let (mut row, time, key) = if view == ResearchResultView::Trades {
            let item = &value.trades[index];
            (
                json!({"phase":phase.label(),"index":index,"row":item}),
                item.time_ms,
                "executed_gate_decision",
            )
        } else {
            let item = &value.equity[index];
            (
                json!({"phase":phase.label(),"index":index,"row":item}),
                item.time_ms,
                "next_open_gate_decision",
            )
        };
        if let Some(trace) = trace {
            let at = trace
                .binary_search_by_key(&time, |row| row.closed_ms)
                .map_err(|_| "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH")?;
            row[key] = json!(&trace[at]);
        }
        rows.push(row);
    }
    Ok((rows, total))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    service: &AnalyticsService,
    job_id: &str,
    root_id: &str,
    expires_at_ms: Option<u64>,
    root: &PortfolioRoot,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    root.validate()?;
    if root.kind != PortfolioKind::PortfolioBacktest {
        return Err(BAD_ROOT.into());
    }
    let request = &root.request;
    if view == ResearchResultView::Export {
        root.require_revisions()?;
    }
    let named = named_portfolio::verify_root(root, request)?;
    let train = checked_leaf(&service.artifacts, root, Phase::Train)?;
    let oos = checked_leaf(&service.artifacts, root, Phase::Oos)?;
    let mut metadata = json!({
        "job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "schema":ROOT_SCHEMA,"quote_currency":root.primary.economic_basis.quote_currency(),
        "split_index":root.split_index,"warmup_bars":root.warmup_bars,
        "known_decisions":root.known_decisions,"unknown_decisions":root.unknown_decisions,
        "no_trade_decisions":root.no_trade_decisions,
        "train_hash":root.train_hash,"oos_hash":root.oos_hash,
        "quality":"counterfactual_historical_publication_unverified",
        "trading_authority":false,
    });
    if let Some(evidence) = &named {
        metadata["named_portfolio"] = json!({
            "receipt":evidence.receipt,
            "decisions":evidence.decisions,
        });
    }
    match view {
        ResearchResultView::Summary => {
            if signed.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            Ok(json!({
                "view":"summary","metadata":metadata,
                "train":root.train_summary,"oos":root.oos_summary,
                "train_achieved_weights":root.train_achieved_weights,
                "oos_achieved_weights":root.oos_achieved_weights,
                "baselines":root.baselines,
                "primary":root.primary,"secondary":root.secondary,
                "side_effects":"none","next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            if signed.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            // A SHA-valid artifact is not enough: replay BOTH independent
            // money windows from immutable source bytes and the frozen graphs.
            // The 8,192-bar admission bound makes semantic proof total, not
            // conditional on an unadvertised runtime resource decision.
            let primary = result_integrity::checked_typed_port(&service.artifacts, &root.primary)?;
            let secondary =
                result_integrity::checked_typed_port(&service.artifacts, &root.secondary)?;
            let fresh = compute_with_proof(&service.artifacts, request, || false, named.is_some())?;
            if let Some(evidence) = &named
                && fresh.decision_proof.as_ref() != Some(&evidence.decisions)
            {
                return Err("NAMED_PORTFOLIO_TARGET_REPLAY_MISMATCH".into());
            }
            if !fresh.matches_replay(root, &train, &oos) {
                return Err("PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH".into());
            }
            let mut export = json!({
                "view":"export","metadata":metadata,
                "integrity":{
                    "quality":"partial",
                    "primary_source":primary,"secondary_source":secondary,
                    "train_result_artifact":root.train_result_artifact,
                    "oos_result_artifact":root.oos_result_artifact,
                    "semantic_reexecution_verified":true,
                    "operation_revisions_verified":true,
                    "operation_revisions":root.operation_revisions,
                    "semantic_reexecution_windows_verified":2,
                    "source_checksums_verified":true,
                    "historical_publication_verified":false,
                    "statistical_significance_verified":false,
                    "reason_code":null,
                },
                "train":root.train_summary,"oos":root.oos_summary,
                "train_achieved_weights":root.train_achieved_weights,
                "oos_achieved_weights":root.oos_achieved_weights,
                "baselines":root.baselines,
                "side_effects":"none","trading_authority":false,
            });
            if named.is_some() {
                export["integrity"]["named_recipe_reexecution_verified"] = json!(true);
            }
            Ok(export)
        }
        ResearchResultView::Trades | ResearchResultView::Equity => {
            let offset = signed.map(|token| token.offset).unwrap_or(0);
            let (rows, total) = paged_rows(&train, &oos, view, offset, usize::from(limit), None)?;
            let end = offset + rows.len();
            let next_cursor = if end < total {
                Some(
                    cursor::Cursor::new(job_id, root_id, root_id, view, end, None)
                        .encode(signing_key)?,
                )
            } else {
                None
            };
            Ok(json!({
                "view":view,"metadata":metadata,
                "rows":rows,
                "returned_rows":end-offset,"total_rows":total,
                "next_cursor":next_cursor,
            }))
        }
        ResearchResultView::Variants => Err("PORTFOLIO_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
