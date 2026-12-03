//! Immutable P1-C2 transfer readback. The selected P1-C1 allocation is
//! frozen; each later SPOT pair starts a separate 10,000-quote cash ledger.
//! Cheap summaries/pages are SHA-root-bound but do not claim replay proof.
//! Export runs the full anchor and target semantic reconstruction under the
//! same Research heavy memory lease as P1-C1, never using live orders.

use super::{
    AnalyticsService, cursor, portfolio_anchor_transfer,
    portfolio_contracts::{TransferAnchor, TransferPeriodEvidence, TransferSummary},
    result::read_verified_result,
    result_integrity,
};
use okx_research::{ResearchArtifactStore, portfolio_replay::PortfolioReplaySummary};
use okx_research_protocol::analytics::{
    JointPinnedPort, PortfolioSignalWeights, ResearchRequest, ResearchResultView,
};
use serde_json::{Value, json};

const BAD_ROOT: &str = "PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID";
const BAD_ECONOMICS: &str = "PORTFOLIO_ANCHOR_TRANSFER_RESULT_ECONOMIC_MISMATCH";
const BAD_REEXECUTION: &str = "PORTFOLIO_ANCHOR_TRANSFER_RESULT_SEMANTIC_REEXECUTION_MISMATCH";
const MAX_TARGETS: usize = 4;
const MAX_BARS: usize = 8_192;
const MAX_PAGE: usize = 20;
const MAX_RESPONSE_BYTES: usize = 11_000;

fn checked_text<'a>(value: &'a Value, field: &str, max_len: usize) -> Result<&'a str, String> {
    value[field]
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= max_len)
        .ok_or_else(|| BAD_ROOT.into())
}

fn sha256(value: &str) -> Result<&str, String> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return Err(BAD_ROOT.into());
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(BAD_ROOT.into());
    }
    Ok(value)
}

fn checked_number(value: &Value, field: &str) -> Result<f64, String> {
    value[field]
        .as_f64()
        .filter(|number| number.is_finite())
        .ok_or_else(|| BAD_ROOT.into())
}

fn checked_port(source: &Value, expected: &JointPinnedPort) -> Result<(), String> {
    if source["instrument"].as_str() != Some(expected.instrument.as_str())
        || source["timeframe_ms"].as_u64() != Some(expected.timeframe_ms)
        || source["start_ms"].as_u64() != Some(expected.start_ms)
        || source["end_ms"].as_u64() != Some(expected.end_ms)
        || source["dataset_artifact"].as_str() != Some(expected.artifact_id.as_str())
        || source["economic_basis"]["product"] != "spot"
        || source["economic_basis"]["historical_rules_verified"] != false
        || source["economic_basis"]["historical_fees_verified"] != false
    {
        return Err(BAD_ROOT.into());
    }
    sha256(checked_text(source, "dataset_artifact", 71)?)?;
    sha256(checked_text(source, "dataset_hash", 71)?)?;
    Ok(())
}

fn checked_root(root: &Value) -> Result<ResearchRequest, String> {
    let fields = root.as_object().ok_or(BAD_ROOT)?;
    let keys = [
        "kind",
        "schema",
        "producer",
        "request",
        "anchor",
        "computed",
        "target_artifacts",
        "data_mode",
        "historical_publication_verified",
        "semantic_reexecution_supported",
        "trading_authority",
        "side_effects",
    ];
    if fields.len() != keys.len()
        || keys.iter().any(|key| !fields.contains_key(*key))
        || root["kind"] != "portfolio_anchor_transfer"
        || root["schema"] != portfolio_anchor_transfer::ROOT_SCHEMA
        || root["data_mode"] != "counterfactual"
        || root["historical_publication_verified"] != false
        || root["semantic_reexecution_supported"] != true
        || root["trading_authority"] != false
        || root["side_effects"] != "none"
    {
        return Err(BAD_ROOT.into());
    }
    // Direct test-only services may omit producer. Real workers must supply
    // a valid binary digest; compiled source-tree claims are optional.
    let _: Option<crate::producer::Producer> =
        serde_json::from_value(root["producer"].clone()).map_err(|_| BAD_ROOT)?;
    let request: ResearchRequest =
        serde_json::from_value(root["request"].clone()).map_err(|_| BAD_ROOT)?;
    request
        .validate_portfolio_anchor_transfer()
        .map_err(|_| BAD_ROOT)?;
    let ResearchRequest::PortfolioAnchorTransfer {
        ref anchor,
        ref targets,
        ..
    } = request
    else {
        return Err(BAD_ROOT.into());
    };
    let selected_id = checked_text(&root["anchor"], "selected_id", 32)?;
    if root["anchor"]["job_id"].as_str() != Some(anchor.job_id.as_str())
        || root["anchor"]["result_id"].as_str() != Some(anchor.result_id.as_str())
        || root["anchor"]["selection_basis"] != "last_fold_train_only"
        || root["anchor"]["last_fold_index"]
            .as_u64()
            .is_none_or(|index| index >= 4)
        || root["anchor"]["anchor_dataset_end_ms"].as_u64().is_none()
        || serde_json::from_value::<PortfolioSignalWeights>(
            root["anchor"]["primary_weights"].clone(),
        )
        .is_err()
        || serde_json::from_value::<PortfolioSignalWeights>(
            root["anchor"]["secondary_weights"].clone(),
        )
        .is_err()
        || root["computed"]["schema"] != "okx.research.spot-portfolio-anchor-transfer-computed/v1"
        || root["computed"]["selection"] != "frozen_last_anchor_train_winner"
        || root["computed"]["target_selection_performed"] != false
        || root["computed"]["target_period_capital"] != "independent_10000_quote_each"
        || !root["computed"]["compounded_nav"].is_null()
        || root["computed"]["pooled_statistical_significance"] != false
        || root["computed"]["target_durations"] != "reported_individually_not_normalized"
        || root["computed"]["historical_publication_verified"] != false
        || root["computed"]["trading_authority"] != false
        || root["computed"]["side_effects"] != "none"
    {
        return Err(BAD_ROOT.into());
    }
    let items = root["computed"]["targets"].as_array().ok_or(BAD_ROOT)?;
    let references = root["target_artifacts"].as_array().ok_or(BAD_ROOT)?;
    if !(2..=MAX_TARGETS).contains(&items.len())
        || items.len() != targets.len()
        || references.len() != items.len()
        || root["computed"]["target_count"].as_u64() != Some(items.len() as u64)
        || root["computed"]["positive_target_periods"]
            .as_u64()
            .is_none_or(|count| count > items.len() as u64)
        || root["computed"]["beat_buy_hold_target_periods"]
            .as_u64()
            .is_none_or(|count| count > items.len() as u64)
    {
        return Err(BAD_ROOT.into());
    }
    let quote = checked_text(&root["computed"], "quote_currency", 32)?;
    let mut previous_end = root["anchor"]["anchor_dataset_end_ms"]
        .as_u64()
        .ok_or(BAD_ROOT)?;
    for (index, (item, target)) in items.iter().zip(targets).enumerate() {
        let artifact = references[index].as_str().ok_or(BAD_ROOT)?;
        sha256(artifact)?;
        if references[..index].contains(&references[index])
            || item["index"].as_u64() != Some(index as u64)
            || item["selected_id"].as_str() != Some(selected_id)
            || item["start_ms"].as_u64() != Some(target.primary.start_ms)
            || item["end_ms"].as_u64() != Some(target.primary.end_ms)
            || item["start_ms"]
                .as_u64()
                .is_none_or(|start| start < previous_end)
            || item["local_selection_performed"] != false
            || item["initial_capital_quote"] != "10000"
            || checked_number(item, "cash_return_fraction")? != 0.0
            || item["primary"]["economic_basis"]["quote_currency"] != quote
            || item["secondary"]["economic_basis"]["quote_currency"] != quote
        {
            return Err(BAD_ROOT.into());
        }
        checked_port(&item["primary"], &target.primary)?;
        checked_port(&item["secondary"], &target.secondary)?;
        let start = item["score_start_index"].as_u64().ok_or(BAD_ROOT)?;
        let end = item["score_end_index"].as_u64().ok_or(BAD_ROOT)?;
        let raw = item["raw_bars"].as_u64().ok_or(BAD_ROOT)?;
        let scored = item["scored_bars"].as_u64().ok_or(BAD_ROOT)?;
        if start == 0
            || end != raw
            || raw > MAX_BARS as u64
            || end.checked_sub(start) != Some(scored)
            || scored < 30
        {
            return Err(BAD_ROOT.into());
        }
        if item["stress"]
            .as_array()
            .is_none_or(|stress| stress.len() != 3)
        {
            return Err(BAD_ROOT.into());
        }
        previous_end = target.primary.end_ms;
    }
    Ok(request)
}

fn compact_economics(summary: &Value) -> Result<Value, String> {
    Ok(json!({
        "final_nav_exact":checked_text(summary, "final_nav_exact", 48)?,
        "net_pnl_exact":checked_text(summary, "net_pnl_exact", 48)?,
        "fees_exact":checked_text(summary, "fees_exact", 48)?,
        "turnover_exact":checked_text(summary, "turnover_exact", 48)?,
        "return_fraction":checked_number(summary, "return_fraction")?,
        "max_drawdown_fraction":checked_number(summary, "max_drawdown_fraction")?,
        "trades":summary["trades"].as_u64().ok_or(BAD_ROOT)?,
    }))
}

fn compact_source(source: &Value) -> Result<Value, String> {
    Ok(json!({
        "instrument":checked_text(source, "instrument", 128)?,
        "dataset_artifact":sha256(checked_text(source, "dataset_artifact", 71)?)?,
        "dataset_hash":sha256(checked_text(source, "dataset_hash", 71)?)?,
        "quote_currency":checked_text(&source["economic_basis"], "quote_currency", 32)?,
        "historical_rules_verified":false,
        "historical_fees_verified":false,
    }))
}

fn compact_transfer(root: &Value) -> Result<Value, String> {
    let computed = &root["computed"];
    let mut periods = Vec::new();
    for item in computed["targets"].as_array().ok_or(BAD_ROOT)? {
        let stress = item["stress"].as_array().ok_or(BAD_ROOT)?;
        if stress.len() != 3 {
            return Err(BAD_ROOT.into());
        }
        let mut scenarios = Vec::with_capacity(stress.len());
        for (index, scenario) in stress.iter().enumerate() {
            let expected = ["fee_plus_5", "slip_plus_5", "joint_plus_10"][index];
            if scenario["id"] != expected {
                return Err(BAD_ROOT.into());
            }
            scenarios.push(json!({
                "id":expected,
                "taker_fee_bps":checked_number(scenario, "taker_fee_bps")?,
                "slippage_bps":checked_number(scenario, "slippage_bps")?,
                "net_pnl_exact":checked_text(&scenario["oos_summary"], "net_pnl_exact", 48)?,
            }));
        }
        periods.push(json!({
            "index":item["index"],
            "start_ms":item["start_ms"],
            "end_ms":item["end_ms"],
            "scored_bars":item["scored_bars"],
            "selected_id":item["selected_id"],
            "primary":compact_source(&item["primary"])?,
            "secondary":compact_source(&item["secondary"])?,
            "selected":compact_economics(&item["selected_summary"])?,
            "buy_hold":compact_economics(&item["buy_hold_summary"])?,
            "cash_return_fraction":checked_number(item, "cash_return_fraction")?,
            "stress":scenarios,
        }));
    }
    Ok(json!({
        "projection":"okx.research.spot-portfolio-transfer-compact/v1",
        "quote_currency":checked_text(computed, "quote_currency", 32)?,
        "target_count":computed["target_count"],
        "positive_target_periods":computed["positive_target_periods"],
        "beat_buy_hold_target_periods":computed["beat_buy_hold_target_periods"],
        "selection":computed["selection"],
        "target_selection_performed":false,
        "target_period_capital":computed["target_period_capital"],
        "compounded_nav":null,
        "pooled_statistical_significance":false,
        "target_durations":computed["target_durations"],
        "historical_publication_verified":false,
        "targets":periods,
    }))
}

fn metadata(job_id: &str, root_id: &str, expires_at_ms: Option<u64>, root: &Value) -> Value {
    json!({
        "job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "schema":portfolio_anchor_transfer::ROOT_SCHEMA,
        "quote_currency":root["computed"]["quote_currency"],
        "target_count":root["computed"]["target_count"],
        "quality":"counterfactual_historical_publication_unverified",
        "trading_authority":false,
    })
}

fn bounded(response: Value) -> Result<Value, String> {
    if serde_json::to_vec(&response).map_err(|_| BAD_ROOT)?.len() > MAX_RESPONSE_BYTES {
        return Err("PORTFOLIO_ANCHOR_TRANSFER_RESULT_RESPONSE_LIMIT".into());
    }
    Ok(response)
}

fn replay_shape(value: &Value, scored_bars: usize) -> bool {
    let Some(trades) = value["trades"].as_array() else {
        return false;
    };
    let Some(equity) = value["equity"].as_array() else {
        return false;
    };
    value["code_version"].as_str().is_some()
        && value["hash"]
            .as_str()
            .and_then(|hash| sha256(hash).ok())
            .is_some()
        && value["summary"]["trades"].as_u64() == Some(trades.len() as u64)
        && value["score_end"].as_u64().is_some()
        && value["score_start"].as_u64().is_some()
        && equity.len() == scored_bars
        && trades.len() <= 4 * MAX_BARS
        && serde_json::from_value::<PortfolioReplaySummary>(value["summary"].clone()).is_ok()
}

fn checked_target_at(
    store: &ResearchArtifactStore,
    root: &Value,
    index: usize,
) -> Result<Value, String> {
    let id = root["target_artifacts"][index].as_str().ok_or(BAD_ROOT)?;
    let leaf: Value = read_verified_result(store, id)?;
    let expected = &root["computed"]["targets"][index];
    let scored = expected["scored_bars"]
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .ok_or(BAD_ROOT)?;
    if leaf["index"].as_u64() != Some(index as u64)
        || leaf["selected_id"] != root["anchor"]["selected_id"]
        || !replay_shape(&leaf["selected"], scored)
        || !replay_shape(&leaf["buy_hold"], scored)
        || leaf["selected"]["score_start"] != expected["score_start_index"]
        || leaf["selected"]["score_end"] != expected["score_end_index"]
        || leaf["buy_hold"]["score_start"] != expected["score_start_index"]
        || leaf["buy_hold"]["score_end"] != expected["score_end_index"]
        || leaf["selected"]["hash"] != expected["selected_hash"]
        || leaf["selected"]["summary"] != expected["selected_summary"]
        || leaf["buy_hold"]["hash"] != expected["buy_hold_hash"]
        || leaf["buy_hold"]["summary"] != expected["buy_hold_summary"]
    {
        return Err(BAD_ECONOMICS.into());
    }
    let stresses = leaf["stress"].as_array().ok_or(BAD_ECONOMICS)?;
    let expected_stress = expected["stress"].as_array().ok_or(BAD_ROOT)?;
    if stresses.len() != 3 || expected_stress.len() != 3 {
        return Err(BAD_ECONOMICS.into());
    }
    for (index, (actual, expected)) in stresses.iter().zip(expected_stress).enumerate() {
        if actual["id"] != ["fee_plus_5", "slip_plus_5", "joint_plus_10"][index]
            || actual["id"] != expected["id"]
            || !replay_shape(&actual["result"], scored)
            || actual["result"]["score_start"] != leaf["selected"]["score_start"]
            || actual["result"]["score_end"] != leaf["selected"]["score_end"]
            || actual["result"]["hash"] != expected["oos_hash"]
            || actual["result"]["summary"] != expected["oos_summary"]
        {
            return Err(BAD_ECONOMICS.into());
        }
    }
    Ok(leaf)
}

fn page_rows(
    store: &ResearchArtifactStore,
    root: &Value,
    view: ResearchResultView,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, usize), String> {
    let key = match view {
        ResearchResultView::Trades => "trades",
        ResearchResultView::Equity => "equity",
        _ => return Err("PORTFOLIO_ANCHOR_TRANSFER_RESULT_VIEW_UNSUPPORTED".into()),
    };
    let periods = root["computed"]["targets"].as_array().ok_or(BAD_ROOT)?;
    let mut lengths = Vec::with_capacity(periods.len());
    let mut total = 0usize;
    for period in periods {
        let count = match view {
            ResearchResultView::Trades => period["selected_summary"]["trades"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or(BAD_ROOT)?,
            _ => period["scored_bars"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok())
                .ok_or(BAD_ROOT)?,
        };
        if count > 4 * MAX_BARS || (view == ResearchResultView::Equity && count == 0) {
            return Err("PORTFOLIO_ANCHOR_TRANSFER_RESULT_ROWS_LIMIT".into());
        }
        total = total
            .checked_add(count)
            .ok_or("PORTFOLIO_ANCHOR_TRANSFER_RESULT_ROWS_LIMIT")?;
        lengths.push(count);
    }
    if offset > total {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let mut skip = offset;
    let mut rows = Vec::with_capacity(limit);
    for (target_index, &count) in lengths.iter().enumerate() {
        if skip >= count {
            skip -= count;
            continue;
        }
        let take = (count - skip).min(limit.saturating_sub(rows.len()));
        if take == 0 {
            return Ok((rows, total));
        }
        let leaf = checked_target_at(store, root, target_index)?;
        let entries = leaf["selected"][key].as_array().ok_or(BAD_ECONOMICS)?;
        if entries.len() != count {
            return Err(BAD_ECONOMICS.into());
        }
        for (index, row) in entries[skip..skip + take].iter().enumerate() {
            rows.push(json!({
                "target_index":target_index,
                "phase":"selected",
                "index":skip+index,
                "row":row,
            }));
        }
        skip = 0;
        if rows.len() == limit {
            return Ok((rows, total));
        }
    }
    Ok((rows, total))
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
    let metadata = metadata(job_id, root_id, expires_at_ms, root);
    match view {
        ResearchResultView::Summary => {
            if signed.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            bounded(json!({
                "view":"summary","metadata":metadata,
                "anchor":root["anchor"],
                "transfer":compact_transfer(root)?,
                "semantic_reexecution_verified":false,
                "side_effects":"none","trading_authority":false,
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            if signed.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            let periods = root["computed"]["targets"].as_array().ok_or(BAD_ROOT)?;
            for period in periods {
                // The SHA-pinned source IDs and dataset hashes already appear
                // in transfer.targets. Verify the underlying bytes without
                // duplicating eight full source manifests in this bounded
                // response; every pair is covered by the aggregate proof.
                result_integrity::checked_port(&service.artifacts, &period["primary"])?;
                result_integrity::checked_port(&service.artifacts, &period["secondary"])?;
            }
            // This reruns the entire referenced P1-C1 anchor (all candidate
            // folds, no future selection), and then every later selected,
            // buy/hold and frozen-cost scenario from the exact source bytes.
            let fresh = portfolio_anchor_transfer::recompute_transfer(service, &request, || false)?;
            let expected_anchor: TransferAnchor =
                serde_json::from_value(root["anchor"].clone()).map_err(|_| BAD_ROOT)?;
            let expected_summary: TransferSummary =
                serde_json::from_value(root["computed"].clone()).map_err(|_| BAD_ROOT)?;
            if fresh.anchor != expected_anchor
                || fresh.summary != expected_summary
                || fresh.target_evidence.len() != periods.len()
            {
                return Err(BAD_REEXECUTION.into());
            }
            for (index, expected) in fresh.target_evidence.iter().enumerate() {
                let stored: TransferPeriodEvidence =
                    serde_json::from_value(checked_target_at(&service.artifacts, root, index)?)
                        .map_err(|_| BAD_ECONOMICS)?;
                if &stored != expected {
                    return Err(BAD_REEXECUTION.into());
                }
            }
            bounded(json!({
                "view":"export","metadata":metadata,
                "anchor":root["anchor"],
                "transfer":compact_transfer(root)?,
                "integrity":{
                    "quality":"partial",
                    "anchor_result_artifact":root["anchor"]["result_id"],
                    "target_result_artifacts":root["target_artifacts"],
                    "target_source_pairs_verified":periods.len(),
                    "source_checksums_verified":true,
                    "anchor_semantic_reexecution_verified":true,
                    "semantic_reexecution_verified":true,
                    "semantic_reexecution_windows_verified":periods.len(),
                    "train_only_frozen_selection_verified":true,
                    "buy_hold_and_cash_baselines_verified":true,
                    "frozen_oos_cost_stress_verified":true,
                    "historical_publication_verified":false,
                    "pooled_statistical_significance_verified":false,
                    "compounded_nav":null,
                    "reason_code":null,
                },
                "side_effects":"none","trading_authority":false,
            }))
        }
        ResearchResultView::Trades | ResearchResultView::Equity => {
            let offset = signed.map(|token| token.offset).unwrap_or(0);
            let (rows, total) = page_rows(
                &service.artifacts,
                root,
                view,
                offset,
                (limit as usize).min(MAX_PAGE),
            )?;
            let end = offset.saturating_add(rows.len());
            let next_cursor = if end < total {
                Some(
                    cursor::Cursor::new(job_id, root_id, root_id, view, end, None)
                        .encode(signing_key)?,
                )
            } else {
                None
            };
            bounded(json!({
                "view":view,"metadata":metadata,
                "rows":rows,"returned_rows":end-offset,"total_rows":total,
                "next_cursor":next_cursor,
                "semantic_reexecution_verified":false,
            }))
        }
        ResearchResultView::Variants => {
            Err("PORTFOLIO_ANCHOR_TRANSFER_RESULT_VIEW_UNSUPPORTED".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay() -> Value {
        let digest = format!("sha256:{}", "a".repeat(64));
        json!({
            "code_version":"test","score_start":1,"score_end":31,
            "hash":digest,
            "summary":{
                "initial_nav_exact":"10000",
                "final_cash_exact":"9000",
                "final_primary_base_exact":"10",
                "final_secondary_base_exact":"0",
                "final_nav_exact":"10000",
                "net_pnl_exact":"0",
                "fees_exact":"1.00",
                "turnover_exact":"1000",
                "return_fraction":0.0,"max_drawdown_fraction":0.1,
                "trades":1,"rebalances":1,"unknown_decisions":0,
                "no_trade_decisions":0,"below_min_notional":0,
                "cash_limited_buys":0,
            },
            "trades":[{"side":"buy","quantity_exact":"10"}],
            "equity":(0..30).map(|index| json!({
                "time_ms":index * 60_000,"nav_exact":"10000",
            })).collect::<Vec<_>>(),
        })
    }

    fn fixture_store() -> (tempfile::TempDir, ResearchArtifactStore, Value) {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let sample = replay();
        let stress = ["fee_plus_5", "slip_plus_5", "joint_plus_10"]
            .iter()
            .map(|id| json!({"id":id,"result":sample}))
            .collect::<Vec<_>>();
        let summary = &sample["summary"];
        let sha = sample["hash"].clone();
        let mut ids = Vec::new();
        for index in 0..2 {
            let evidence = json!({
                "index":index,"selected_id":"base",
                "selected":sample,"buy_hold":sample,"stress":stress,
            });
            ids.push(store.publish_evidence(&evidence).unwrap().0);
        }
        let reports = (0..2)
            .map(|index| {
                json!({
                    "index":index,"score_start_index":1,"score_end_index":31,
                    "scored_bars":30,"selected_id":"base",
                    "selected_hash":sha,"selected_summary":summary,
                    "buy_hold_hash":sha,"buy_hold_summary":summary,
                    "stress":[
                        {"id":"fee_plus_5","oos_hash":sha,"oos_summary":summary},
                        {"id":"slip_plus_5","oos_hash":sha,"oos_summary":summary},
                        {"id":"joint_plus_10","oos_hash":sha,"oos_summary":summary},
                    ],
                })
            })
            .collect::<Vec<_>>();
        let root = json!({
            "anchor":{"selected_id":"base"},
            "computed":{"targets":reports},"target_artifacts":ids,
        });
        (temp, store, root)
    }

    #[test]
    fn target_pages_are_exact_signed_and_cross_only_requested_leaves() {
        let (_temp, store, mut root) = fixture_store();
        let (rows, total) = page_rows(&store, &root, ResearchResultView::Equity, 29, 3).unwrap();
        assert_eq!((rows.len(), total), (3, 60));
        assert_eq!(rows[0]["target_index"], 0);
        assert_eq!(rows[0]["index"], 29);
        assert_eq!(rows[1]["target_index"], 1);
        assert_eq!(rows[1]["index"], 0);
        assert_eq!(rows[2]["index"], 1);
        let (trades, total) = page_rows(&store, &root, ResearchResultView::Trades, 0, 2).unwrap();
        assert_eq!((trades.len(), total), (2, 2));
        let token =
            cursor::Cursor::new("job", "root", "root", ResearchResultView::Equity, 30, None)
                .encode(&[51u8; 32])
                .unwrap();
        let parsed = cursor::Cursor::decode(&token, &[51u8; 32]).unwrap();
        assert_eq!(parsed.offset, 30);
        assert_eq!(
            parsed
                .matches("job", "root", "root", ResearchResultView::Trades)
                .unwrap_err(),
            "CURSOR_MISMATCH"
        );
        let mut wrong = token.into_bytes();
        let signature_start = wrong.iter().rposition(|byte| *byte == b'.').unwrap() + 1;
        wrong[signature_start] = if wrong[signature_start] == b'A' {
            b'B'
        } else {
            b'A'
        };
        assert_eq!(
            cursor::Cursor::decode(std::str::from_utf8(&wrong).unwrap(), &[51u8; 32]).unwrap_err(),
            "INVALID_CURSOR"
        );

        let original = root["target_artifacts"][1].clone();
        root["target_artifacts"][1] = json!("sha256:deadbeef");
        assert_eq!(
            page_rows(&store, &root, ResearchResultView::Equity, 0, 1)
                .unwrap()
                .0
                .len(),
            1
        );
        assert!(page_rows(&store, &root, ResearchResultView::Equity, 30, 1).is_err());
        root["target_artifacts"][1] = original;
        root["computed"]["targets"][0]["selected_hash"] = json!("sha256:tampered");
        assert_eq!(
            page_rows(&store, &root, ResearchResultView::Equity, 0, 1).unwrap_err(),
            BAD_ECONOMICS
        );
    }

    #[test]
    fn summary_projection_is_bounded_and_never_compounds_independent_targets() {
        let (_temp, _store, mut root) = fixture_store();
        // Four admitted windows, 32-byte base and quote symbols, maximal
        // exact strings, SHA-pinned identifiers, and nontrivial large-bar
        // economics are a deliberately adversarial *output-size* fixture.
        // Without a compact Export proof, this valid shape crossed 11 KiB.
        let long_exact = "9".repeat(48);
        let long_quote = "Q".repeat(32);
        let source = json!({
            "instrument":format!("{}-{long_quote}", "B".repeat(32)),
            "dataset_artifact":format!("sha256:{}", "c".repeat(64)),
            "dataset_hash":format!("sha256:{}", "d".repeat(64)),
            "economic_basis":{"quote_currency":long_quote},
        });
        for report in root["computed"]["targets"].as_array_mut().unwrap() {
            report["primary"] = source.clone();
            report["secondary"] = source.clone();
            report["start_ms"] = json!(9_000_000_000_000_000_000_u64);
            report["end_ms"] = json!(9_000_000_000_000_001_000_u64);
            report["scored_bars"] = json!(8_192);
            report["selected_id"] = json!("S".repeat(32));
            report["cash_return_fraction"] = json!(0.0);
            for label in ["selected_summary", "buy_hold_summary"] {
                for field in [
                    "final_nav_exact",
                    "net_pnl_exact",
                    "fees_exact",
                    "turnover_exact",
                ] {
                    report[label][field] = json!(long_exact);
                }
                report[label]["trades"] = json!(32_768);
            }
            for scenario in report["stress"].as_array_mut().unwrap() {
                scenario["taker_fee_bps"] = json!(10_000.0);
                scenario["slippage_bps"] = json!(10_000.0);
                scenario["oos_summary"]["net_pnl_exact"] = json!(long_exact);
            }
        }
        // Preserve the strongest admitted target count even for this pure
        // formatting test; no published artifact or old root is rewritten.
        let originals = root["computed"]["targets"].as_array().unwrap().clone();
        root["computed"]["targets"] =
            json!([originals[0], originals[1], originals[0], originals[1],]);
        root["computed"]["quote_currency"] = json!(long_quote);
        root["computed"]["target_count"] = json!(4);
        root["computed"]["positive_target_periods"] = json!(0);
        root["computed"]["beat_buy_hold_target_periods"] = json!(0);
        root["computed"]["selection"] = json!("frozen_last_anchor_train_winner");
        root["computed"]["target_period_capital"] = json!("independent_10000_quote_each");
        root["computed"]["target_durations"] = json!("reported_individually_not_normalized");
        root["anchor"] = json!({
            "job_id":"a".repeat(64),"result_id":format!("sha256:{}", "b".repeat(64)),
            "last_fold_index":3,"selected_id":"S".repeat(32),
            "primary_weights":{"on_true_bps":10_000,"on_false_bps":10_000},
            "secondary_weights":{"on_true_bps":10_000,"on_false_bps":10_000},
            "anchor_dataset_end_ms":9_000_000_000_000_000_000_u64,
            "selection_basis":"last_fold_train_only",
        });
        let display = compact_transfer(&root).unwrap();
        assert_eq!(display["targets"].as_array().unwrap().len(), 4);
        assert!(display["compounded_nav"].is_null());
        let projected = bounded(json!({
            "view":"summary",
            "metadata":metadata("j".repeat(64).as_str(),"r".repeat(71).as_str(),Some(u64::MAX),&root),
            "anchor":root["anchor"],
            "transfer":display,"semantic_reexecution_verified":false,
            "side_effects":"none", "trading_authority":false,
            "next_cursor":null,
        }))
        .unwrap();
        assert!(serde_json::to_vec(&projected).unwrap().len() <= MAX_RESPONSE_BYTES);
        let export = bounded(json!({
            "view":"export",
            "metadata":metadata("j".repeat(64).as_str(),"r".repeat(71).as_str(),Some(u64::MAX),&root),
            "anchor":root["anchor"],
            "transfer":compact_transfer(&root).unwrap(),
            "integrity":{
                "quality":"partial",
                "anchor_result_artifact":"r".repeat(71),
                "target_result_artifacts":(0..4).map(|index| format!("sha256:{index:064x}"))
                    .collect::<Vec<_>>(),
                "target_source_pairs_verified":4,
                "source_checksums_verified":true,
                "anchor_semantic_reexecution_verified":true,
                "semantic_reexecution_verified":true,
                "semantic_reexecution_windows_verified":4,
                "train_only_frozen_selection_verified":true,
                "buy_hold_and_cash_baselines_verified":true,
                "frozen_oos_cost_stress_verified":true,
                "historical_publication_verified":false,
                "pooled_statistical_significance_verified":false,
                "compounded_nav":null,"reason_code":null,
            },
            "side_effects":"none","trading_authority":false,
        }))
        .unwrap();
        assert!(serde_json::to_vec(&export).unwrap().len() <= MAX_RESPONSE_BYTES);
    }

    #[test]
    fn unknown_schema_and_forged_replay_shape_are_fail_closed() {
        for root in [
            json!({}),
            json!({"kind":"portfolio_backtest"}),
            json!({"kind":"portfolio_anchor_transfer","schema":"v2"}),
        ] {
            assert_eq!(checked_root(&root).unwrap_err(), BAD_ROOT);
        }
        let mut invalid_trades = replay();
        assert!(replay_shape(&invalid_trades, 30));
        invalid_trades["summary"]["trades"] = json!(3);
        assert!(!replay_shape(&invalid_trades, 30));
        let mut invalid_equity = replay();
        invalid_equity["equity"] = json!([]);
        assert!(!replay_shape(&invalid_equity, 30));
    }
}
