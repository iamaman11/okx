//! P1-D1: combined native Boolean gate -> one shared-cash SPOT portfolio.
//!
//! Only typed admission, versioned gate lineage and result presentation are
//! new. Graph evaluation, null propagation, next-open Decimal ledger, costs,
//! OOS split, and buy/hold baseline reuse the P1-B1 Research implementation.
//! No Engine, account ledger, venue writes or financial SQLite are touched.

use super::{
    AnalyticsService, cpu_executor, cursor, portfolio_backtest, result::read_verified_result,
    result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::{
    JOINT_GATE_PORTFOLIO_BACKTEST_VERSION, JointBooleanGate, ResearchRequest, ResearchResultView,
    TargetExposureV1,
};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::Ordering};

pub(super) const ROOT_SCHEMA: &str = "okx.research.joint-gate-spot-portfolio/v1";
const BAD_ROOT: &str = "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID";

/// The full semantic Export must hold the same heavy/RAM permit as a job.
pub(super) fn is_joint_gate_portfolio_job(
    service: &AnalyticsService,
    job_id: &str,
) -> Result<bool, String> {
    let job = service.jobs.get(job_id)?;
    let Some(root_id) = job.artifact.as_deref() else {
        return Ok(false);
    };
    let root: Value = read_verified_result(&service.artifacts, root_id)?;
    Ok(root["kind"] == "joint_gate_portfolio_backtest")
}

fn provenance(request: &ResearchRequest) -> Result<Value, String> {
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
    Ok(json!({
        "version":JOINT_GATE_PORTFOLIO_BACKTEST_VERSION,
        "gate":gate,
        "targets":targets,
        "primary_graph_sha256":okx_research::canonical_sha256(primary_graph)
            .map_err(|error| error.to_string())?,
        "secondary_graph_sha256":okx_research::canonical_sha256(secondary_graph)
            .map_err(|error| error.to_string())?,
        "input_signal":"evaluate_joint_graph.combined_signal",
        "native_join":"exact_closed",
        "native_graphs":"causal_closed_boolean_or_event",
        "unknown_policy":"hold",
        "warmup_policy":"no_trade",
        "allocation_basis":"joint_boolean_gate",
        "settlement":"one_quote_currency_shared_cash_next_open_decimal",
    }))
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
                    .and_then(Value::as_array)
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
                store
                    .publish_evidence(&json!({
                        "kind":"joint_gate_portfolio_backtest",
                        "schema":ROOT_SCHEMA,
                        "producer":producer,
                        "request":request,
                        "gate_provenance":gate_provenance,
                        "gate_decisions_artifact":gate_decisions_artifact,
                        "gate_decisions_count":gate_decisions_count,
                        "primary":result.primary,
                        "secondary":result.secondary,
                        "split_index":result.split_index,
                        "warmup_bars":result.warmup_bars,
                        "known_decisions":result.known_decisions,
                        "unknown_decisions":result.unknown_decisions,
                        "no_trade_decisions":result.no_trade_decisions,
                        "train_result_artifact":train_artifact,
                        "oos_result_artifact":oos_artifact,
                        "train_summary":result.train["summary"],
                        "oos_summary":result.oos["summary"],
                        "train_hash":result.train["hash"],
                        "oos_hash":result.oos["hash"],
                        "train_achieved_weights":result.train_achieved_weights,
                        "oos_achieved_weights":result.oos_achieved_weights,
                        "baselines":{
                            "all_cash":{
                                "train_return_fraction":0.0,
                                "oos_return_fraction":0.0,
                            },
                            "equal_weight_50_50_buy_and_hold":{
                                "train":result.train_buy_hold["summary"],
                                "oos":result.oos_buy_hold["summary"],
                                "train_hash":result.train_buy_hold["hash"],
                                "oos_hash":result.oos_buy_hold["hash"],
                            },
                        },
                        "data_mode":"counterfactual",
                        "historical_publication_verified":false,
                        "semantic_reexecution_supported":true,
                        "selection_uses_holdout":false,
                        "trading_authority":false,
                        "side_effects":"none",
                    }))
                    .map_err(|e| e.to_string())
                    .map(|(id, _)| id)
            })
            .await
    }
}

fn checked_root(root: &Value) -> Result<ResearchRequest, String> {
    if root["kind"] != "joint_gate_portfolio_backtest"
        || root["schema"] != ROOT_SCHEMA
        || root["data_mode"] != "counterfactual"
        || root["historical_publication_verified"] != false
        || root["semantic_reexecution_supported"] != true
        || root["selection_uses_holdout"] != false
        || root["trading_authority"] != false
        || root["side_effects"] != "none"
        || root["split_index"].as_u64().is_none()
        || root["warmup_bars"].as_u64().is_none()
        || root["known_decisions"].as_u64().is_none()
        || root["unknown_decisions"].as_u64().is_none()
        || root["no_trade_decisions"].as_u64().is_none()
        || root["gate_decisions_artifact"].as_str().is_none()
        || root["gate_decisions_count"]
            .as_u64()
            .is_none_or(|count| !(1..=8192).contains(&count))
        || root["train_result_artifact"].as_str().is_none()
        || root["oos_result_artifact"].as_str().is_none()
        || root["train_achieved_weights"]["primary_fraction"]
            .as_f64()
            .is_none()
        || root["oos_achieved_weights"]["primary_fraction"]
            .as_f64()
            .is_none()
        || root["baselines"]["all_cash"]["train_return_fraction"] != 0.0
        || root["baselines"]["all_cash"]["oos_return_fraction"] != 0.0
        || root["baselines"]["equal_weight_50_50_buy_and_hold"]["train"].is_null()
        || root["baselines"]["equal_weight_50_50_buy_and_hold"]["oos"].is_null()
    {
        return Err(BAD_ROOT.into());
    }
    let request: ResearchRequest =
        serde_json::from_value(root["request"].clone()).map_err(|_| BAD_ROOT)?;
    request
        .validate_joint_gate_portfolio_backtest()
        .map_err(|_| BAD_ROOT)?;
    let ResearchRequest::JointGatePortfolioBacktest {
        ref primary,
        ref secondary,
        ..
    } = request
    else {
        return Err(BAD_ROOT.into());
    };
    if root["gate_provenance"] != provenance(&request).map_err(|_| BAD_ROOT)? {
        return Err(BAD_ROOT.into());
    }
    for (side, port) in [("primary", primary), ("secondary", secondary)] {
        if root[side]["instrument"].as_str() != Some(port.instrument.as_str())
            || root[side]["timeframe_ms"].as_u64() != Some(port.timeframe_ms)
            || root[side]["start_ms"].as_u64() != Some(port.start_ms)
            || root[side]["end_ms"].as_u64() != Some(port.end_ms)
            || root[side]["dataset_artifact"].as_str() != Some(port.artifact_id.as_str())
            || root[side]["dataset_hash"].as_str().is_none()
        {
            return Err(BAD_ROOT.into());
        }
    }
    Ok(request)
}

fn checked_leaf(store: &ResearchArtifactStore, root: &Value, phase: &str) -> Result<Value, String> {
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
    root: &Value,
    request: &ResearchRequest,
) -> Result<Value, String> {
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
    let id = root["gate_decisions_artifact"].as_str().ok_or(BAD_ROOT)?;
    let trace: Value = read_verified_result(store, id)?;
    let rows = trace
        .as_array()
        .filter(|rows| {
            !rows.is_empty()
                && rows.len() <= 8192
                && Some(rows.len() as u64) == root["gate_decisions_count"].as_u64()
        })
        .ok_or("JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH")?;
    let invalid = || "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH".to_owned();
    let mut counters = [0_u64; 3]; // known, unknown, no-trade
    for (index, row) in rows.iter().enumerate() {
        let closed_ms = primary
            .start_ms
            .checked_add(
                (index as u64 + 1)
                    .checked_mul(primary.timeframe_ms)
                    .ok_or_else(invalid)?,
            )
            .ok_or_else(invalid)?;
        if row["closed_ms"].as_u64() != Some(closed_ms) {
            return Err(invalid());
        }
        let signal = |key: &str| -> Result<Option<f64>, String> {
            let value = row.get(key).ok_or_else(invalid)?;
            if value.is_null() {
                Ok(None)
            } else if value.as_f64() == Some(0.0) || value.as_f64() == Some(1.0) {
                Ok(value.as_f64())
            } else {
                Err(invalid())
            }
        };
        let primary_signal = signal("primary_signal")?;
        let secondary_signal = signal("secondary_signal")?;
        let combined =
            okx_strategy_core::stream::boolean_gate(op, primary_signal, secondary_signal)
                .map_err(|_| invalid())?;
        if signal("combined_signal")? != combined {
            return Err(invalid());
        }
        let warmup = root["warmup_bars"].as_u64().ok_or_else(invalid)?;
        let expected = if index as u64 + 1 < warmup {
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
        let actual: TargetExposureV1 =
            serde_json::from_value(row["target"].clone()).map_err(|_| invalid())?;
        if actual != expected {
            return Err(invalid());
        }
    }
    if rows.len() as u64 != (primary.end_ms - primary.start_ms) / primary.timeframe_ms
        || counters[0] != root["known_decisions"].as_u64().ok_or_else(invalid)?
        || counters[1] != root["unknown_decisions"].as_u64().ok_or_else(invalid)?
        || counters[2] != root["no_trade_decisions"].as_u64().ok_or_else(invalid)?
    {
        return Err(invalid());
    }
    Ok(trace)
}

/// A decision is only available after its closed bar; trade time_ms is the
/// next open at exactly that close. Equity is marked at the current close,
/// whose decision is explicitly labelled for the following open.
fn paged_annotated_rows(
    root: &Value,
    train: &Value,
    oos: &Value,
    trace: &Value,
    view: ResearchResultView,
) -> Result<Vec<Value>, String> {
    let mut rows = portfolio_backtest::paged_rows(root, train, oos, view)?;
    let trace_rows = trace.as_array().ok_or(BAD_ROOT)?;
    for entry in &mut rows {
        let time = entry["row"]["time_ms"]
            .as_u64()
            .ok_or("JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH")?;
        let index = trace_rows
            .binary_search_by_key(&time, |row| row["closed_ms"].as_u64().unwrap_or(u64::MAX))
            .map_err(|_| "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH")?;
        let key = if view == ResearchResultView::Trades {
            "executed_gate_decision"
        } else {
            "next_open_gate_decision"
        };
        entry[key] = trace_rows[index].clone();
    }
    Ok(rows)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    service: &AnalyticsService,
    job_id: &str,
    root_id: &str,
    expires_at_ms: Option<u64>,
    root: &Value,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    let request = checked_root(root)?;
    let train = checked_leaf(&service.artifacts, root, "train")?;
    let oos = checked_leaf(&service.artifacts, root, "oos")?;
    let trace = checked_gate_decisions(&service.artifacts, root, &request)?;
    let metadata = json!({
        "job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "schema":ROOT_SCHEMA,"quote_currency":root["primary"]["economic_basis"]["quote_currency"],
        "gate_provenance":root["gate_provenance"],
        "gate_decisions_artifact":root["gate_decisions_artifact"],
        "gate_decisions_count":root["gate_decisions_count"],
        "split_index":root["split_index"],"warmup_bars":root["warmup_bars"],
        "known_decisions":root["known_decisions"],"unknown_decisions":root["unknown_decisions"],
        "no_trade_decisions":root["no_trade_decisions"],
        "train_hash":root["train_hash"],"oos_hash":root["oos_hash"],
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
                "train":root["train_summary"],"oos":root["oos_summary"],
                "train_achieved_weights":root["train_achieved_weights"],
                "oos_achieved_weights":root["oos_achieved_weights"],
                "baselines":root["baselines"],
                "primary":root["primary"],"secondary":root["secondary"],
                "gate_provenance":root["gate_provenance"],
                "gate_decisions_artifact":root["gate_decisions_artifact"],
                "gate_decisions_count":root["gate_decisions_count"],
                "side_effects":"none","next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            if signed.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            let primary = result_integrity::checked_port(&service.artifacts, &root["primary"])?;
            let secondary = result_integrity::checked_port(&service.artifacts, &root["secondary"])?;
            // Full immutable semantic proof, including both pinned SHA sources,
            // native graph gates, strict-null target mapping, two independent
            // OOS/train Decimal windows and buy/hold counterfactuals.
            let fresh = portfolio_backtest::compute(&service.artifacts, &request, || false)?;
            if fresh.primary != root["primary"]
                || fresh.secondary != root["secondary"]
                || fresh.gate_decisions.as_ref() != Some(&trace)
                || fresh.train != train
                || fresh.oos != oos
                || fresh.train_achieved_weights != root["train_achieved_weights"]
                || fresh.oos_achieved_weights != root["oos_achieved_weights"]
                || fresh.train_buy_hold["summary"]
                    != root["baselines"]["equal_weight_50_50_buy_and_hold"]["train"]
                || fresh.oos_buy_hold["summary"]
                    != root["baselines"]["equal_weight_50_50_buy_and_hold"]["oos"]
                || fresh.train_buy_hold["hash"]
                    != root["baselines"]["equal_weight_50_50_buy_and_hold"]["train_hash"]
                || fresh.oos_buy_hold["hash"]
                    != root["baselines"]["equal_weight_50_50_buy_and_hold"]["oos_hash"]
                || fresh.split_index != root["split_index"].as_u64().unwrap_or(0) as usize
                || fresh.warmup_bars != root["warmup_bars"].as_u64().unwrap_or(0) as usize
                || fresh.known_decisions != root["known_decisions"].as_u64().unwrap_or(0) as usize
                || fresh.unknown_decisions
                    != root["unknown_decisions"].as_u64().unwrap_or(0) as usize
                || fresh.no_trade_decisions
                    != root["no_trade_decisions"].as_u64().unwrap_or(0) as usize
            {
                return Err("JOINT_GATE_PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH".into());
            }
            Ok(json!({
                "view":"export","metadata":metadata,
                "integrity":{
                    "quality":"partial",
                    "primary_source":primary,"secondary_source":secondary,
                    "train_result_artifact":root["train_result_artifact"],
                    "oos_result_artifact":root["oos_result_artifact"],
                    "semantic_reexecution_verified":true,
                    "semantic_reexecution_windows_verified":2,
                    "source_checksums_verified":true,
                    "gate_provenance_verified":true,
                    "gate_decisions_verified":true,
                    "gate_decisions_artifact":root["gate_decisions_artifact"],
                    "historical_publication_verified":false,
                    "statistical_significance_verified":false,
                    "reason_code":null,
                },
                "train":root["train_summary"],"oos":root["oos_summary"],
                "train_achieved_weights":root["train_achieved_weights"],
                "oos_achieved_weights":root["oos_achieved_weights"],
                "baselines":root["baselines"],
                "gate_provenance":root["gate_provenance"],
                "gate_decisions_count":root["gate_decisions_count"],
                "side_effects":"none","trading_authority":false,
            }))
        }
        ResearchResultView::Trades | ResearchResultView::Equity => {
            let rows = paged_annotated_rows(root, &train, &oos, &trace, view)?;
            let offset = signed.map(|token| token.offset).unwrap_or(0);
            if offset > rows.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            let page_limit = (limit as usize).min(portfolio_backtest::MAX_PAGE);
            let end = offset.saturating_add(page_limit).min(rows.len());
            let next_cursor = if end < rows.len() {
                Some(
                    cursor::Cursor::new(job_id, root_id, root_id, view, end, None)
                        .encode(signing_key)?,
                )
            } else {
                None
            };
            Ok(json!({
                "view":view,"metadata":metadata,
                "rows":&rows[offset..end],
                "returned_rows":end-offset,"total_rows":rows.len(),
                "next_cursor":next_cursor,
            }))
        }
        ResearchResultView::Variants => Err("JOINT_GATE_PORTFOLIO_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
