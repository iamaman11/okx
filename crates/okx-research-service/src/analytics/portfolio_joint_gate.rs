//! P1-D1: combined native Boolean gate -> one shared-cash SPOT portfolio.
//!
//! Only typed admission, versioned gate lineage and result presentation are
//! new. Graph evaluation, null propagation, next-open Decimal ledger, costs,
//! OOS split, and buy/hold baseline reuse the P1-B1 Research implementation.
//! No Engine, account ledger, venue writes or financial SQLite are touched.

use super::{
    AnalyticsService, cpu_executor, cursor,
    portfolio_backtest::{self, Phase},
    portfolio_contracts::*,
    result::read_bounded_evidence,
    result_integrity,
};
use okx_research::{ArtifactId, ResearchArtifactStore, portfolio_replay::PortfolioReplayResult};
use okx_research_protocol::analytics::{
    JOINT_GATE_PORTFOLIO_BACKTEST_VERSION, JointBooleanGate, ResearchRequest, ResearchResultView,
    TargetExposureV1,
};
use okx_research_protocol::research_ipc::ResearchSha256Ref;
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

pub(super) const ROOT_SCHEMA: &str = "okx.research.joint-gate-spot-portfolio/v1";
const BAD_ROOT: &str = "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID";

pub(super) fn provenance(request: &ResearchRequest) -> Result<GateProvenance, String> {
    let ResearchRequest::JointGatePortfolioBacktest {
        gate,
        targets,
        primary_graph,
        secondary_graph,
        ..
    } = request
    else {
        return Err("JOINT_GATE_PORTFOLIO_REQUEST_KIND_MISMATCH".into());
    };
    let hash = |value: String| ResearchSha256Ref::new(value).map_err(str::to_owned);
    Ok(GateProvenance {
        version: JOINT_GATE_PORTFOLIO_BACKTEST_VERSION.into(),
        gate: *gate,
        targets: *targets,
        primary_graph_sha256: hash(
            okx_research::canonical_sha256(primary_graph).map_err(|error| error.to_string())?,
        )?,
        secondary_graph_sha256: hash(
            okx_research::canonical_sha256(secondary_graph).map_err(|error| error.to_string())?,
        )?,
        input_signal: "evaluate_joint_graph.combined_signal".into(),
        native_join: "exact_closed".into(),
        native_graphs: "causal_closed_boolean_or_event".into(),
        unknown_policy: "hold".into(),
        warmup_policy: "no_trade".into(),
        allocation_basis: "joint_boolean_gate".into(),
        settlement: "one_quote_currency_shared_cash_next_open_decimal".into(),
    })
}

impl AnalyticsService {
    pub(super) async fn execute_joint_gate_portfolio_backtest(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let store = self.artifacts.clone();
        let producer = self.producer.clone();
        self.cpu
            .run(cancel, move |token| {
                let cancelled = || token.load(Ordering::Acquire);
                let gate_provenance = provenance(&request)?;
                let result = portfolio_backtest::compute(&store, &request, cancelled)?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let gate_decisions = result
                    .gate_decisions
                    .as_ref()
                    .filter(|rows| !rows.is_empty() && rows.len() <= 8192)
                    .ok_or("JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID")?;
                let gate_decisions_count = gate_decisions.len();
                let gate_decisions_artifact = store
                    .publish_evidence(gate_decisions)
                    .map_err(|error| error.to_string())?
                    .0;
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
                root.gate_provenance = Some(gate_provenance);
                root.gate_decisions_artifact =
                    Some(ArtifactId::try_from(gate_decisions_artifact).map_err(|_| BAD_ROOT)?);
                root.gate_decisions_count = Some(gate_decisions_count);
                root.validate()?;
                store
                    .publish_evidence(&root)
                    .map_err(|e| e.to_string())
                    .map(|(id, _)| id)
            })
            .await
    }
}

fn checked_leaf(
    store: &ResearchArtifactStore,
    root: &PortfolioRoot,
    phase: Phase,
) -> Result<PortfolioReplayResult, String> {
    portfolio_backtest::checked_leaf(store, root, phase).map_err(|error| {
        if error == "PORTFOLIO_RESULT_ECONOMIC_MISMATCH" {
            "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH".into()
        } else {
            error
        }
    })
}

fn checked_gate_decisions(
    store: &ResearchArtifactStore,
    root: &PortfolioRoot,
    request: &ResearchRequest,
) -> Result<Vec<GateDecision>, String> {
    let ResearchRequest::JointGatePortfolioBacktest {
        primary,
        gate,
        targets,
        ..
    } = request
    else {
        return Err(BAD_ROOT.into());
    };
    let op = match gate {
        JointBooleanGate::And => okx_strategy_core::query_plan::SeriesOp::And,
        JointBooleanGate::Or => okx_strategy_core::query_plan::SeriesOp::Or,
    };
    let id = root.gate_decisions_artifact.as_ref().ok_or(BAD_ROOT)?;
    let trace: Vec<GateDecision> = read_bounded_evidence(store, id)?;
    let invalid = || "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH".to_owned();
    if trace.is_empty() || trace.len() > 8192 || Some(trace.len()) != root.gate_decisions_count {
        return Err(invalid());
    }
    let mut counters = [0_usize; 3]; // known, unknown, no-trade
    for (index, row) in trace.iter().enumerate() {
        let closed_ms = primary
            .start_ms
            .checked_add(
                (index as u64 + 1)
                    .checked_mul(primary.timeframe_ms)
                    .ok_or_else(invalid)?,
            )
            .ok_or_else(invalid)?;
        if row.closed_ms != closed_ms {
            return Err(invalid());
        }
        let signal = |value: Option<f64>| -> Result<Option<f64>, String> {
            if value.is_none_or(|bit| bit == 0.0 || bit == 1.0) {
                Ok(value)
            } else {
                Err(invalid())
            }
        };
        let primary_signal = signal(row.primary_signal)?;
        let secondary_signal = signal(row.secondary_signal)?;
        let combined =
            okx_strategy_core::stream::boolean_gate(op, primary_signal, secondary_signal)
                .map_err(|_| invalid())?;
        if signal(row.combined_signal)? != combined {
            return Err(invalid());
        }
        let expected = if index + 1 < root.warmup_bars {
            counters[2] += 1;
            TargetExposureV1::NoTrade {}
        } else {
            match combined {
                None => {
                    counters[1] += 1;
                    TargetExposureV1::Unknown {
                        reason: "joint_gate_signal_unknown".into(),
                    }
                }
                Some(bit) => {
                    counters[0] += 1;
                    let weights = if bit == 1.0 {
                        targets.on_true
                    } else {
                        targets.on_false
                    };
                    TargetExposureV1::SetWeights {
                        primary_bps: weights.primary_bps,
                        secondary_bps: weights.secondary_bps,
                    }
                }
            }
        };
        if row.target != expected {
            return Err(invalid());
        }
    }
    if trace.len() as u64 != (primary.end_ms - primary.start_ms) / primary.timeframe_ms
        || counters[0] != root.known_decisions
        || counters[1] != root.unknown_decisions
        || counters[2] != root.no_trade_decisions
    {
        return Err(invalid());
    }
    Ok(trace)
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
    if root.kind != PortfolioKind::JointGatePortfolioBacktest {
        return Err(BAD_ROOT.into());
    }
    let request = &root.request;
    let train = checked_leaf(&service.artifacts, root, Phase::Train)?;
    let oos = checked_leaf(&service.artifacts, root, Phase::Oos)?;
    let trace = checked_gate_decisions(&service.artifacts, root, request)?;
    let metadata = json!({
        "job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "schema":ROOT_SCHEMA,"quote_currency":root.primary.economic_basis.quote_currency(),
        "gate_provenance":root.gate_provenance,
        "gate_decisions_artifact":root.gate_decisions_artifact,
        "gate_decisions_count":root.gate_decisions_count,
        "split_index":root.split_index,"warmup_bars":root.warmup_bars,
        "known_decisions":root.known_decisions,"unknown_decisions":root.unknown_decisions,
        "no_trade_decisions":root.no_trade_decisions,
        "train_hash":root.train_hash,"oos_hash":root.oos_hash,
        "quality":"counterfactual_historical_publication_unverified",
        "trading_authority":false,
    });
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
                "gate_provenance":root.gate_provenance,
                "gate_decisions_artifact":root.gate_decisions_artifact,
                "gate_decisions_count":root.gate_decisions_count,
                "side_effects":"none","next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            if signed.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            root.require_revisions()?;
            let primary = result_integrity::checked_typed_port(&service.artifacts, &root.primary)?;
            let secondary =
                result_integrity::checked_typed_port(&service.artifacts, &root.secondary)?;
            // Full immutable semantic proof, including both pinned SHA sources,
            // native graph gates, strict-null target mapping, two independent
            // OOS/train Decimal windows and buy/hold counterfactuals.
            let fresh = portfolio_backtest::compute(&service.artifacts, request, || false)?;
            if !fresh.matches_replay(root, &train, &oos)
                || fresh.gate_decisions.as_ref() != Some(&trace)
            {
                return Err("JOINT_GATE_PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH".into());
            }
            Ok(json!({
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
                    "gate_provenance_verified":true,
                    "gate_decisions_verified":true,
                    "gate_decisions_artifact":root.gate_decisions_artifact,
                    "historical_publication_verified":false,
                    "statistical_significance_verified":false,
                    "reason_code":null,
                },
                "train":root.train_summary,"oos":root.oos_summary,
                "train_achieved_weights":root.train_achieved_weights,
                "oos_achieved_weights":root.oos_achieved_weights,
                "baselines":root.baselines,
                "gate_provenance":root.gate_provenance,
                "gate_decisions_count":root.gate_decisions_count,
                "side_effects":"none","trading_authority":false,
            }))
        }
        ResearchResultView::Trades | ResearchResultView::Equity => {
            let offset = signed.map(|token| token.offset).unwrap_or(0);
            let (rows, total) = portfolio_backtest::paged_rows(
                &train,
                &oos,
                view,
                offset,
                usize::from(limit),
                Some(&trace),
            )?;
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
        ResearchResultView::Variants => Err("JOINT_GATE_PORTFOLIO_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
