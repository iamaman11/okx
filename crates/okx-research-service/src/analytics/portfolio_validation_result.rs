//! Immutable P1-C1 portfolio walk-forward readback.
//!
//! The writer holds two SHA-pinned SPOT sources and one independently
//! initialized economic experiment per fold. A content-addressed root alone
//! does not prove the selection: Export must reexecute every candidate,
//! frozen OOS window, cash/buy-and-hold baseline and cost stress from the
//! original source bytes under Research's existing heavy resource lease.

use super::{
    AnalyticsService, cursor,
    portfolio_contracts::{ValidationFoldEvidence, ValidationSummary},
    portfolio_validation,
    result::read_verified_result,
    result_integrity,
};
use okx_research::{ResearchArtifactStore, portfolio_replay::PortfolioReplaySummary};
use okx_research_protocol::analytics::{ResearchRequest, ResearchResultView};
use serde_json::{Value, json};

const BAD_ROOT: &str = "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID";
const BAD_ECONOMICS: &str = "PORTFOLIO_VALIDATION_RESULT_ECONOMIC_MISMATCH";
const BAD_REEXECUTION: &str = "PORTFOLIO_VALIDATION_RESULT_SEMANTIC_REEXECUTION_MISMATCH";
const MAX_FOLDS: usize = 4;
const MAX_PAGE: usize = 20;
const MAX_ECONOMIC_PAGE: usize = 8;
// Edge's normal MCP response budget is 12_288 bytes including its envelope.
// Keep this read-only result substantially below it at the protocol maxima
// (four folds, eight train candidates), leaving space for Edge framing.
const MAX_COMPACT_RESPONSE_BYTES: usize = 11_000;

fn checked_root(root: &Value) -> Result<ResearchRequest, String> {
    let required = [
        "kind",
        "schema",
        "producer",
        "request",
        "computed",
        "fold_artifacts",
        "primary",
        "secondary",
        "data_mode",
        "historical_publication_verified",
        "semantic_reexecution_supported",
        "trading_authority",
        "side_effects",
    ];
    let fields = root.as_object().ok_or(BAD_ROOT)?;
    if fields.len() != required.len() || required.iter().any(|key| !fields.contains_key(*key)) {
        return Err(BAD_ROOT.into());
    }
    if root["kind"] != "portfolio_validation"
        || root["schema"] != portfolio_validation::ROOT_SCHEMA
        || root["data_mode"] != "counterfactual"
        || root["historical_publication_verified"] != false
        || root["semantic_reexecution_supported"] != true
        || root["trading_authority"] != false
        || root["side_effects"] != "none"
    {
        return Err(BAD_ROOT.into());
    }
    // A library-only Research service has no process producer identity. In a
    // running Edge worker the present identity must still deserialize through
    // Producer's strict binary digest and optional source attestations.
    let _: Option<crate::producer::Producer> =
        serde_json::from_value(root["producer"].clone()).map_err(|_| BAD_ROOT)?;
    let request: ResearchRequest =
        serde_json::from_value(root["request"].clone()).map_err(|_| BAD_ROOT)?;
    request
        .validate_portfolio_backtest()
        .map_err(|_| BAD_ROOT)?;
    let ResearchRequest::PortfolioBacktest {
        ref primary,
        ref secondary,
        ref validation,
        ..
    } = request
    else {
        return Err(BAD_ROOT.into());
    };
    if validation.is_none()
        || root["primary"] != root["computed"]["primary"]
        || root["secondary"] != root["computed"]["secondary"]
        || root["computed"]["mode"] != "expanding_walk_forward"
        || root["computed"]["train_selection"] != "prefix_only"
        || root["computed"]["fold_capital"] != "independent_10000_quote_each"
        || root["computed"]["statistical_significance"] != "not_evaluated"
        || root["computed"]["historical_publication_verified"] != false
        || root["computed"]["trading_authority"] != false
        || root["computed"]["side_effects"] != "none"
    {
        return Err(BAD_ROOT.into());
    }
    for (side, port) in [("primary", primary), ("secondary", secondary)] {
        let saved = &root[side];
        if saved["instrument"].as_str() != Some(port.instrument.as_str())
            || saved["timeframe_ms"].as_u64() != Some(port.timeframe_ms)
            || saved["start_ms"].as_u64() != Some(port.start_ms)
            || saved["end_ms"].as_u64() != Some(port.end_ms)
            || saved["dataset_artifact"].as_str() != Some(port.artifact_id.as_str())
            || saved["dataset_hash"].as_str().is_none()
        {
            return Err(BAD_ROOT.into());
        }
    }
    let fold_summaries = root["computed"]["folds"].as_array().ok_or(BAD_ROOT)?;
    let refs = root["fold_artifacts"].as_array().ok_or(BAD_ROOT)?;
    if !(2..=MAX_FOLDS).contains(&fold_summaries.len()) || refs.len() != fold_summaries.len() {
        return Err(BAD_ROOT.into());
    }
    if root["computed"]["fold_count"].as_u64() != Some(fold_summaries.len() as u64)
        || !(2..=8).contains(&root["computed"]["candidate_count"].as_u64().unwrap_or(0))
    {
        return Err(BAD_ROOT.into());
    }
    for (index, item) in fold_summaries.iter().enumerate() {
        if item["fold_index"].as_u64() != Some(index as u64)
            || refs[index].as_str().is_none()
            || refs[..index].contains(&refs[index])
        {
            return Err(BAD_ROOT.into());
        }
    }
    Ok(request)
}

fn replay_shape(value: &Value) -> bool {
    let Some(summary) = value["summary"].as_object() else {
        return false;
    };
    let Some(trades) = value["trades"].as_array() else {
        return false;
    };
    let Some(equity) = value["equity"].as_array() else {
        return false;
    };
    let Some(trade_count) = summary.get("trades").and_then(Value::as_u64) else {
        return false;
    };
    value["hash"].as_str().is_some()
        && value["code_version"].as_str().is_some()
        && value["score_start"].as_u64().is_some()
        && value["score_end"].as_u64().is_some()
        && trade_count == trades.len() as u64
        && !equity.is_empty()
        && equity.len() <= 8_192
        && trades.len() <= 4 * 8_192
}

fn metadata(job_id: &str, root_id: &str, expires_at_ms: Option<u64>, root: &Value) -> Value {
    json!({
        "job_id":job_id,
        "result_id":root_id,
        "expires_at_ms":expires_at_ms,
        "schema":portfolio_validation::ROOT_SCHEMA,
        "quote_currency":root["primary"]["economic_basis"]["quote_currency"],
        "folds":root["fold_artifacts"].as_array().map_or(0, Vec::len),
        "quality":"counterfactual_historical_publication_unverified",
        "trading_authority":false,
    })
}

fn checked_text<'a>(value: &'a Value, field: &str, max_len: usize) -> Result<&'a str, String> {
    value[field]
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= max_len)
        .ok_or_else(|| BAD_ROOT.into())
}

fn checked_number(value: &Value, field: &str) -> Result<f64, String> {
    value[field]
        .as_f64()
        .filter(|number| number.is_finite())
        .ok_or_else(|| BAD_ROOT.into())
}

/// Stable, deliberately small public projection. Full Decimal ledger evidence,
/// all original candidate summaries and exact replay hashes remain in the
/// immutable root/fold artifacts, and Export checks all of them in full.
fn compact_economics(summary: &Value) -> Result<Value, String> {
    Ok(json!({
        "net_pnl_exact":checked_text(summary, "net_pnl_exact", 48)?,
        "return_fraction":checked_number(summary, "return_fraction")?,
        "max_drawdown_fraction":checked_number(summary, "max_drawdown_fraction")?,
        "trades":summary["trades"].as_u64().ok_or(BAD_ROOT)?,
    }))
}

fn compact_source(source: &Value) -> Result<Value, String> {
    let basis = &source["economic_basis"];
    Ok(json!({
        "instrument":checked_text(source, "instrument", 128)?,
        "timeframe_ms":source["timeframe_ms"].as_u64().ok_or(BAD_ROOT)?,
        "start_ms":source["start_ms"].as_u64().ok_or(BAD_ROOT)?,
        "end_ms":source["end_ms"].as_u64().ok_or(BAD_ROOT)?,
        "dataset_artifact":checked_text(source, "dataset_artifact", 80)?,
        "dataset_hash":checked_text(source, "dataset_hash", 80)?,
        "economic_basis":{
            "product":checked_text(basis, "product", 16)?,
            "base_asset":checked_text(basis, "base_asset", 32)?,
            "quote_currency":checked_text(basis, "quote_currency", 32)?,
            "historical_rules_verified":basis["historical_rules_verified"].as_bool().ok_or(BAD_ROOT)?,
            "historical_fees_verified":basis["historical_fees_verified"].as_bool().ok_or(BAD_ROOT)?,
        },
    }))
}

fn compact_validation(root: &Value) -> Result<Value, String> {
    let computed = &root["computed"];
    let fold_summaries = computed["folds"].as_array().ok_or(BAD_ROOT)?;
    let candidate_count = computed["candidate_count"].as_u64().ok_or(BAD_ROOT)?;
    if !(2..=MAX_FOLDS).contains(&fold_summaries.len()) || !(2..=8).contains(&candidate_count) {
        return Err(BAD_ROOT.into());
    }
    let mut folds = Vec::with_capacity(fold_summaries.len());
    for fold in fold_summaries {
        let candidates = fold["candidates"].as_array().ok_or(BAD_ROOT)?;
        let stress = fold["stress"].as_array().ok_or(BAD_ROOT)?;
        if candidates.len() != candidate_count as usize || stress.len() != 3 {
            return Err(BAD_ROOT.into());
        }
        let mut ranked = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            ranked.push(json!({
                "id":checked_text(candidate, "id", 32)?,
                "train_net_pnl_exact":checked_text(candidate, "train_net_pnl_exact", 48)?,
                "train_max_drawdown_fraction":checked_number(candidate, "train_max_drawdown_fraction")?,
            }));
        }
        let selected = checked_text(fold, "selected_id", 32)?;
        if !candidates
            .iter()
            .any(|candidate| candidate["id"] == selected)
        {
            return Err(BAD_ROOT.into());
        }
        let mut scenarios = Vec::with_capacity(stress.len());
        for scenario in stress {
            scenarios.push(json!({
                "id":checked_text(scenario, "id", 32)?,
                "taker_fee_bps":checked_number(scenario, "taker_fee_bps")?,
                "slippage_bps":checked_number(scenario, "slippage_bps")?,
                "oos_summary":{
                    "net_pnl_exact":checked_text(&scenario["oos_summary"], "net_pnl_exact", 48)?,
                },
            }));
        }
        folds.push(json!({
            "fold_index":fold["fold_index"].as_u64().ok_or(BAD_ROOT)?,
            "train_start_index":fold["train_start_index"].as_u64().ok_or(BAD_ROOT)?,
            "train_end_index":fold["train_end_index"].as_u64().ok_or(BAD_ROOT)?,
            "oos_start_index":fold["oos_start_index"].as_u64().ok_or(BAD_ROOT)?,
            "oos_end_index":fold["oos_end_index"].as_u64().ok_or(BAD_ROOT)?,
            "selected_id":selected,
            "candidates":ranked,
            "selected_oos_summary":compact_economics(&fold["selected_oos_summary"])?,
            "buy_hold_oos_summary":compact_economics(&fold["buy_hold_oos_summary"])?,
            "cash_oos_return_fraction":checked_number(fold, "cash_oos_return_fraction")?,
            "stress":scenarios,
            "selection_uses_holdout":fold["selection_uses_holdout"].as_bool().ok_or(BAD_ROOT)?,
        }));
    }
    Ok(json!({
        "projection":"okx.research.spot-portfolio-validation-compact/v1",
        "mode":computed["mode"],
        "train_selection":computed["train_selection"],
        "fold_capital":computed["fold_capital"],
        "quote_currency":checked_text(computed, "quote_currency", 32)?,
        "fold_count":computed["fold_count"].as_u64().ok_or(BAD_ROOT)?,
        "candidate_count":candidate_count,
        "tested_candidate_count":computed["tested_candidate_count"].as_u64().ok_or(BAD_ROOT)?,
        "positive_oos_folds":computed["positive_oos_folds"].as_u64().ok_or(BAD_ROOT)?,
        "beat_buy_hold_folds":computed["beat_buy_hold_folds"].as_u64().ok_or(BAD_ROOT)?,
        "statistical_significance":computed["statistical_significance"],
        "historical_publication_verified":false,
        "folds":folds,
    }))
}

fn bounded_response(response: Value) -> Result<Value, String> {
    let bytes = serde_json::to_vec(&response).map_err(|_| BAD_ROOT)?;
    if bytes.len() > MAX_COMPACT_RESPONSE_BYTES {
        return Err("PORTFOLIO_VALIDATION_RESULT_RESPONSE_LIMIT".into());
    }
    Ok(response)
}

fn checked_sha256(value: &str) -> Result<&str, String> {
    let hex = value.strip_prefix("sha256:").ok_or(BAD_ECONOMICS)?;
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(BAD_ECONOMICS.into());
    }
    Ok(value)
}

fn checked_replay_hash<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    checked_sha256(checked_text(value, field, 71)?)
}

/// The exact stored ledger summary, not a recomputed or rounded display
/// estimate. All fields survive, including fees, turnover, final cash/base
/// inventory, rebalances and reasons a target could not trade.
fn full_economics(summary: &Value) -> Result<Value, String> {
    let typed: PortfolioReplaySummary =
        serde_json::from_value(summary.clone()).map_err(|_| BAD_ECONOMICS)?;
    for decimal in [
        &typed.initial_nav_exact,
        &typed.final_cash_exact,
        &typed.final_primary_base_exact,
        &typed.final_secondary_base_exact,
        &typed.final_nav_exact,
        &typed.net_pnl_exact,
        &typed.fees_exact,
        &typed.turnover_exact,
    ] {
        if decimal.len() > 48 || decimal.parse::<rust_decimal::Decimal>().is_err() {
            return Err(BAD_ECONOMICS.into());
        }
    }
    serde_json::to_value(typed).map_err(|_| BAD_ECONOMICS.into())
}

/// P1-C2 detailed economic audit without any new request or enum variant.
/// `variants` is the existing typed Research result view. A page materializes
/// at most eight root-bound rows, never hydrating all large ledger leaves.
/// `Export` remains the separate, full SHA/source/semantic proof operation.
fn economic_variants_page(
    root: &Value,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, usize), String> {
    let folds = root["computed"]["folds"].as_array().ok_or(BAD_ROOT)?;
    let references = root["fold_artifacts"].as_array().ok_or(BAD_ROOT)?;
    let candidate_count = root["computed"]["candidate_count"]
        .as_u64()
        .and_then(|count| usize::try_from(count).ok())
        .ok_or(BAD_ROOT)?;
    if !(2..=MAX_FOLDS).contains(&folds.len())
        || !(2..=8).contains(&candidate_count)
        || references.len() != folds.len()
        || limit == 0
        || limit > MAX_ECONOMIC_PAGE
    {
        return Err(BAD_ROOT.into());
    }
    // For each fold: all Train candidates, selected OOS, buy/hold OOS,
    // explicit static-cash control, and three fixed-cost OOS replays.
    let total = folds.len() * (candidate_count + 6);
    if offset > total {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let end = offset.saturating_add(limit).min(total);
    let mut rows = Vec::with_capacity(end - offset);
    let mut ordinal = 0usize;
    for (fold_index, fold) in folds.iter().enumerate() {
        let candidates = fold["candidates"].as_array().ok_or(BAD_ROOT)?;
        let stresses = fold["stress"].as_array().ok_or(BAD_ROOT)?;
        if candidates.len() != candidate_count
            || stresses.len() != 3
            || fold["fold_index"].as_u64() != Some(fold_index as u64)
            || fold["selection_uses_holdout"] != false
        {
            return Err(BAD_ROOT.into());
        }
        let selected_id = checked_text(fold, "selected_id", 32)?;
        let fold_evidence = checked_sha256(references[fold_index].as_str().ok_or(BAD_ROOT)?)?;
        let train_window = json!({
            "start_index":fold["train_start_index"].as_u64().ok_or(BAD_ROOT)?,
            "end_index":fold["train_end_index"].as_u64().ok_or(BAD_ROOT)?,
        });
        let oos_window = json!({
            "start_index":fold["oos_start_index"].as_u64().ok_or(BAD_ROOT)?,
            "end_index":fold["oos_end_index"].as_u64().ok_or(BAD_ROOT)?,
        });
        let mut ids = std::collections::BTreeSet::new();
        let mut winner = None;
        for candidate in candidates {
            let id = checked_text(candidate, "id", 32)?;
            if !ids.insert(id) {
                return Err(BAD_ECONOMICS.into());
            }
            let hash = checked_replay_hash(candidate, "train_hash")?;
            if id == selected_id {
                if candidate["train_summary"] != fold["selected_train_summary"]
                    || candidate["train_hash"] != fold["selected_train_hash"]
                {
                    return Err(BAD_ECONOMICS.into());
                }
                winner = Some(id);
            }
            if (offset..end).contains(&ordinal) {
                rows.push(json!({
                    "kind":"candidate_train",
                    "fold_index":fold_index,
                    "candidate_id":id,
                    "selected":id == selected_id,
                    "window":train_window,
                    "replay_hash":hash,
                    // Only the winning candidate has a published full
                    // train ledger. Nonwinners have scores/hashes in root.
                    "evidence_artifact":if id == selected_id { Some(fold_evidence) } else { None },
                    "summary":full_economics(&candidate["train_summary"])?,
                }));
            }
            ordinal += 1;
        }
        if winner.is_none() {
            return Err(BAD_ECONOMICS.into());
        }
        for (kind, summary_key, hash_key) in [
            ("selected_oos", "selected_oos_summary", "selected_oos_hash"),
            ("buy_hold_oos", "buy_hold_oos_summary", "buy_hold_oos_hash"),
        ] {
            let replay_hash = checked_replay_hash(fold, hash_key)?;
            if (offset..end).contains(&ordinal) {
                rows.push(json!({
                    "kind":kind,
                    "fold_index":fold_index,
                    "selected_id":selected_id,
                    "window":oos_window,
                    "replay_hash":replay_hash,
                    "evidence_artifact":fold_evidence,
                    "summary":full_economics(&fold[summary_key])?,
                    "benchmark_weights_bps":if kind == "buy_hold_oos" {
                        Some([5_000_u16, 5_000_u16])
                    } else { None },
                }));
            }
            ordinal += 1;
        }
        let cash = checked_number(fold, "cash_oos_return_fraction")?;
        if cash != 0.0 {
            return Err(BAD_ECONOMICS.into());
        }
        if (offset..end).contains(&ordinal) {
            rows.push(json!({
                "kind":"cash_baseline_oos",
                "fold_index":fold_index,
                "window":oos_window,
                "cash_return_fraction":cash,
                "model":"static_cash_no_orders",
                "summary":null,
                "replay_hash":null,
                "evidence_artifact":null,
            }));
        }
        ordinal += 1;
        for (scenario_index, stress) in stresses.iter().enumerate() {
            let expected_id = ["fee_plus_5", "slip_plus_5", "joint_plus_10"][scenario_index];
            if stress["id"] != expected_id {
                return Err(BAD_ECONOMICS.into());
            }
            let replay_hash = checked_replay_hash(stress, "oos_hash")?;
            if (offset..end).contains(&ordinal) {
                rows.push(json!({
                    "kind":"stress_oos",
                    "fold_index":fold_index,
                    "selected_id":selected_id,
                    "scenario_id":expected_id,
                    "window":oos_window,
                    "taker_fee_bps":checked_number(stress, "taker_fee_bps")?,
                    "slippage_bps":checked_number(stress, "slippage_bps")?,
                    "replay_hash":replay_hash,
                    "evidence_artifact":fold_evidence,
                    "summary":full_economics(&stress["oos_summary"])?,
                }));
            }
            ordinal += 1;
        }
    }
    if ordinal != total || rows.len() != end - offset {
        return Err(BAD_ECONOMICS.into());
    }
    Ok((rows, total))
}

fn phase_len(fold: &Value, phase: &str, view: ResearchResultView) -> Result<usize, String> {
    let summary_key = match phase {
        "selected_train" => "selected_train_summary",
        "selected_oos" => "selected_oos_summary",
        _ => return Err(BAD_ROOT.into()),
    };
    let count = match view {
        ResearchResultView::Trades => fold[summary_key]["trades"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(BAD_ROOT)?,
        ResearchResultView::Equity => {
            let (start_key, end_key) = match phase {
                "selected_train" => ("train_start_index", "train_end_index"),
                _ => ("oos_start_index", "oos_end_index"),
            };
            let start = fold[start_key].as_u64().ok_or(BAD_ROOT)?;
            let end = fold[end_key].as_u64().ok_or(BAD_ROOT)?;
            usize::try_from(end.checked_sub(start).ok_or(BAD_ROOT)?).map_err(|_| BAD_ROOT)?
        }
        _ => return Err("PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED".into()),
    };
    if count == 0 || count > 4 * 8_192 {
        // Equity must have observations; trade pages may legitimately be empty
        // when every known target is all cash or below minimum notional.
        if count != 0 || view != ResearchResultView::Trades {
            return Err("PORTFOLIO_VALIDATION_RESULT_ROWS_LIMIT".into());
        }
    }
    Ok(count)
}

/// Check a requested SHA-bound fold without reading the other large leaves.
/// Full deterministic replay of *all* folds happens on Export instead.
fn checked_fold_at(
    store: &ResearchArtifactStore,
    root: &Value,
    index: usize,
) -> Result<Value, String> {
    let id = root["fold_artifacts"][index].as_str().ok_or(BAD_ROOT)?;
    let fold: Value = read_verified_result(store, id)?;
    let summary = &root["computed"]["folds"][index];
    if fold["fold_index"].as_u64() != Some(index as u64)
        || fold["selected_id"] != summary["selected_id"]
        || !replay_shape(&fold["selected_train"])
        || !replay_shape(&fold["selected_oos"])
        || !replay_shape(&fold["buy_hold_oos"])
        || fold["selected_train"]["hash"] != summary["selected_train_hash"]
        || fold["selected_oos"]["hash"] != summary["selected_oos_hash"]
        || fold["buy_hold_oos"]["hash"] != summary["buy_hold_oos_hash"]
        || fold["selected_train"]["summary"] != summary["selected_train_summary"]
        || fold["selected_oos"]["summary"] != summary["selected_oos_summary"]
        || fold["buy_hold_oos"]["summary"] != summary["buy_hold_oos_summary"]
    {
        return Err(BAD_ECONOMICS.into());
    }
    let stress = fold["stress"].as_array().ok_or(BAD_ECONOMICS)?;
    let stress_summary = summary["stress"].as_array().ok_or(BAD_ROOT)?;
    if stress.len() != 3 || stress_summary.len() != 3 {
        return Err(BAD_ECONOMICS.into());
    }
    for (actual, expected) in stress.iter().zip(stress_summary) {
        if actual["id"] != expected["id"]
            || !replay_shape(&actual["result"])
            || actual["result"]["hash"] != expected["oos_hash"]
            || actual["result"]["summary"] != expected["oos_summary"]
        {
            return Err(BAD_ECONOMICS.into());
        }
    }
    Ok(fold)
}

/// The cursor indexes the logical concatenation of fold/phase rows, but only
/// the SHA leaf containing the *requested page* is read. This avoids building
/// a large cross-fold vector on every cheap paginated MCP read.
fn paged_rows(
    store: &ResearchArtifactStore,
    root: &Value,
    view: ResearchResultView,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, usize), String> {
    let field = match view {
        ResearchResultView::Trades => "trades",
        ResearchResultView::Equity => "equity",
        _ => return Err("PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED".into()),
    };
    let summaries = root["computed"]["folds"].as_array().ok_or(BAD_ROOT)?;
    let mut total = 0usize;
    for fold in summaries {
        for phase in ["selected_train", "selected_oos"] {
            total = total
                .checked_add(phase_len(fold, phase, view)?)
                .ok_or("PORTFOLIO_VALIDATION_RESULT_ROWS_LIMIT")?;
        }
    }
    if total > 4 * 2 * 8_192 * 4 {
        return Err("PORTFOLIO_VALIDATION_RESULT_ROWS_LIMIT".into());
    }
    if offset > total {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let mut skip = offset;
    let mut rows = Vec::with_capacity(limit);
    let mut cache: Option<(usize, Value)> = None;
    for (fold_index, fold) in summaries.iter().enumerate() {
        for phase in ["selected_train", "selected_oos"] {
            let count = phase_len(fold, phase, view)?;
            if skip >= count {
                skip -= count;
                continue;
            }
            let need = (count - skip).min(limit.saturating_sub(rows.len()));
            if need == 0 {
                return Ok((rows, total));
            }
            if cache.as_ref().is_none_or(|(index, _)| *index != fold_index) {
                cache = Some((fold_index, checked_fold_at(store, root, fold_index)?));
            }
            let saved = &cache.as_ref().ok_or(BAD_ECONOMICS)?.1;
            let entries = saved[phase][field].as_array().ok_or(BAD_ECONOMICS)?;
            if entries.len() != count {
                return Err(BAD_ECONOMICS.into());
            }
            for (local, entry) in entries[skip..skip + need].iter().enumerate() {
                rows.push(json!({
                    "fold_index":fold_index,
                    "phase":phase,
                    "index":skip+local,
                    "row":entry,
                }));
            }
            skip = 0;
            if rows.len() == limit {
                return Ok((rows, total));
            }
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
            bounded_response(json!({
                "view":"summary",
                "metadata":metadata,
                "validation":compact_validation(root)?,
                "primary":compact_source(&root["primary"])?,
                "secondary":compact_source(&root["secondary"])?,
                "side_effects":"none",
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            if signed.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            // Full replay has its own heavy/4-GiB lease. Recompute once,
            // then verify each stored fold sequentially so the original
            // leaves are not all hydrated alongside every fresh replay.
            let primary = result_integrity::checked_port(&service.artifacts, &root["primary"])?;
            let secondary = result_integrity::checked_port(&service.artifacts, &root["secondary"])?;
            let fresh = portfolio_validation::recompute(&service.artifacts, &request, || false)?;
            let count = root["fold_artifacts"].as_array().ok_or(BAD_ROOT)?.len();
            let expected_summary: ValidationSummary =
                serde_json::from_value(root["computed"].clone()).map_err(|_| BAD_ROOT)?;
            if fresh.summary != expected_summary || fresh.fold_evidence.len() != count {
                return Err(BAD_REEXECUTION.into());
            }
            for (index, expected) in fresh.fold_evidence.iter().enumerate() {
                let stored: ValidationFoldEvidence =
                    serde_json::from_value(checked_fold_at(&service.artifacts, root, index)?)
                        .map_err(|_| BAD_ECONOMICS)?;
                if &stored != expected {
                    return Err(BAD_REEXECUTION.into());
                }
            }
            bounded_response(json!({
                "view":"export",
                "metadata":metadata,
                "validation":compact_validation(root)?,
                "integrity":{
                    "quality":"partial",
                    "primary_source":primary,
                    "secondary_source":secondary,
                    "fold_result_artifacts":root["fold_artifacts"],
                    "semantic_reexecution_verified":true,
                    "semantic_reexecution_windows_verified":count,
                    "source_checksums_verified":true,
                    "train_only_candidate_selection_verified":true,
                    "all_candidate_scores_verified":true,
                    "frozen_oos_cost_stress_verified":true,
                    "historical_publication_verified":false,
                    "statistical_significance_verified":false,
                    "reason_code":null,
                },
                "side_effects":"none",
                "trading_authority":false,
            }))
        }
        ResearchResultView::Trades | ResearchResultView::Equity => {
            let offset = signed.map(|token| token.offset).unwrap_or(0);
            let (rows, total) = paged_rows(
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
            Ok(json!({
                "view":view,
                "metadata":metadata,
                "rows":rows,
                "returned_rows":end-offset,
                "total_rows":total,
                "next_cursor":next_cursor,
            }))
        }
        ResearchResultView::Variants => {
            let offset = signed.map(|token| token.offset).unwrap_or(0);
            let (rows, total) =
                economic_variants_page(root, offset, (limit as usize).min(MAX_ECONOMIC_PAGE))?;
            let end = offset.saturating_add(rows.len());
            let next_cursor = if end < total {
                Some(
                    cursor::Cursor::new(job_id, root_id, root_id, view, end, None)
                        .encode(signing_key)?,
                )
            } else {
                None
            };
            bounded_response(json!({
                "view":"variants",
                "metadata":metadata,
                "projection":"portfolio_validation_economic_scenarios/v1",
                "sources":{
                    "primary_dataset_artifact":checked_sha256(
                        checked_text(&root["primary"], "dataset_artifact", 71)?)?,
                    "primary_dataset_hash":checked_sha256(
                        checked_text(&root["primary"], "dataset_hash", 71)?)?,
                    "secondary_dataset_artifact":checked_sha256(
                        checked_text(&root["secondary"], "dataset_artifact", 71)?)?,
                    "secondary_dataset_hash":checked_sha256(
                        checked_text(&root["secondary"], "dataset_hash", 71)?)?,
                },
                "evidence":"sha_bound_root_only_full_semantic_proof_in_export",
                "semantic_reexecution_verified":false,
                "rows":rows,
                "returned_rows":end-offset,
                "total_rows":total,
                "next_cursor":next_cursor,
                "trading_authority":false,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detailed_economics_test_root() -> Value {
        let decimal = "7".repeat(29);
        let hash = format!("sha256:{}", "a".repeat(64));
        let summary = json!({
            "initial_nav_exact":"10000",
            "final_cash_exact":decimal,
            "final_primary_base_exact":decimal,
            "final_secondary_base_exact":decimal,
            "final_nav_exact":decimal,
            "net_pnl_exact":decimal,
            "fees_exact":decimal,
            "turnover_exact":decimal,
            "return_fraction":999_999_999.1234567,
            "max_drawdown_fraction":0.9999999999999999,
            "trades":32_768,
            "rebalances":8_192,
            "unknown_decisions":8_192,
            "no_trade_decisions":8_192,
            "below_min_notional":8_192,
            "cash_limited_buys":8_192,
        });
        let candidates = (0..8).map(|index| json!({
            "id":if index == 0 { "base".to_owned() } else { format!("candidate_{index:022}") },
            "train_hash":hash,
            "train_net_pnl_exact":decimal,
            "train_max_drawdown_fraction":0.9999999999999999,
            "train_summary":summary,
        })).collect::<Vec<_>>();
        let stresses = ["fee_plus_5", "slip_plus_5", "joint_plus_10"]
            .iter()
            .map(|id| {
                json!({
                    "id":id,"taker_fee_bps":15.0,"slippage_bps":15.0,
                    "oos_hash":hash,"oos_summary":summary,
                })
            })
            .collect::<Vec<_>>();
        let folds = (0..4)
            .map(|index| {
                json!({
                    "fold_index":index,
                    "train_start_index":12,"train_end_index":8_000,
                    "oos_start_index":8_000,"oos_end_index":8_192,
                    "selected_id":"base","selection_uses_holdout":false,
                    "candidates":candidates,
                    "selected_train_hash":hash,"selected_train_summary":summary,
                    "selected_oos_hash":hash,"selected_oos_summary":summary,
                    "buy_hold_oos_hash":hash,"buy_hold_oos_summary":summary,
                    "cash_oos_return_fraction":0.0,"stress":stresses,
                })
            })
            .collect::<Vec<_>>();
        json!({
            "primary":{"dataset_hash":hash,"dataset_artifact":hash,
                "economic_basis":{"quote_currency":"USDT"}},
            "secondary":{"dataset_hash":hash,"dataset_artifact":hash},
            "computed":{"candidate_count":8,"folds":folds},
            "fold_artifacts":(0..4)
                .map(|index| format!("sha256:{index:064x}"))
                .collect::<Vec<_>>(),
        })
    }

    #[test]
    fn economic_variants_are_small_full_fidelity_and_signed_across_folds() {
        let root = detailed_economics_test_root();
        let signing_key = [59u8; 32];
        let mut offset = 0;
        let mut pages = 0;
        loop {
            let (rows, total) = economic_variants_page(&root, offset, 8).unwrap();
            assert_eq!(total, 56);
            assert!(!rows.is_empty());
            assert!(rows.len() <= MAX_ECONOMIC_PAGE);
            if offset == 0 {
                assert!(rows.iter().all(|row| row["kind"] == "candidate_train"));
                assert_eq!(rows[0]["selected"], true);
                assert_eq!(rows[7]["selected"], false);
                assert_eq!(rows[0]["summary"]["fees_exact"], "7".repeat(29));
                assert_eq!(rows[0]["summary"]["turnover_exact"], "7".repeat(29));
                assert_eq!(rows[0]["summary"]["final_cash_exact"], "7".repeat(29));
                assert_eq!(rows[1]["evidence_artifact"], Value::Null);
            }
            if offset == 8 {
                assert_eq!(rows[0]["kind"], "selected_oos");
                assert_eq!(rows[1]["kind"], "buy_hold_oos");
                assert_eq!(rows[2]["kind"], "cash_baseline_oos");
                assert!(rows[2]["summary"].is_null());
                assert!(rows[2]["replay_hash"].is_null());
                assert!(rows[2]["evidence_artifact"].is_null());
                assert_eq!(rows[3]["scenario_id"], "fee_plus_5");
                assert_eq!(rows[5]["scenario_id"], "joint_plus_10");
            }
            let next = offset + rows.len();
            let token = if next < total {
                Some(
                    cursor::Cursor::new(
                        "job",
                        "root",
                        "root",
                        ResearchResultView::Variants,
                        next,
                        None,
                    )
                    .encode(&signing_key)
                    .unwrap(),
                )
            } else {
                None
            };
            let output = bounded_response(json!({
                "view":"variants",
                "metadata":metadata("j".repeat(64).as_str(), "r".repeat(71).as_str(), None, &root),
                "projection":"portfolio_validation_economic_scenarios/v1",
                "sources":{
                    "primary_dataset_artifact":root["primary"]["dataset_artifact"],
                    "primary_dataset_hash":root["primary"]["dataset_hash"],
                    "secondary_dataset_artifact":root["secondary"]["dataset_artifact"],
                    "secondary_dataset_hash":root["secondary"]["dataset_hash"],
                },
                "evidence":"sha_bound_root_only_full_semantic_proof_in_export",
                "semantic_reexecution_verified":false,
                "rows":rows,"returned_rows":next-offset,"total_rows":total,
                "next_cursor":token.clone(),"trading_authority":false,
            }))
            .unwrap();
            assert!(serde_json::to_vec(&output).unwrap().len() <= 11_000);
            pages += 1;
            let Some(token) = token else {
                assert_eq!(next, 56);
                break;
            };
            let parsed = cursor::Cursor::decode(&token, &signing_key).unwrap();
            parsed
                .matches("job", "root", "root", ResearchResultView::Variants)
                .unwrap();
            assert_eq!(
                parsed
                    .matches("job", "root", "root", ResearchResultView::Trades)
                    .unwrap_err(),
                "CURSOR_MISMATCH",
            );
            offset = parsed.offset;
        }
        assert_eq!(pages, 7);
    }

    #[test]
    fn detailed_economic_projection_rejects_forged_links_duplicates_and_offsets() {
        let mut root = detailed_economics_test_root();
        assert_eq!(
            economic_variants_page(&root, 57, 8).unwrap_err(),
            "RESULT_CURSOR_OUT_OF_RANGE",
        );
        root["computed"]["folds"][0]["candidates"][1]["id"] = json!("base");
        assert_eq!(
            economic_variants_page(&root, 0, 8).unwrap_err(),
            BAD_ECONOMICS
        );
        let mut root = detailed_economics_test_root();
        root["computed"]["folds"][0]["selected_train_hash"] = json!("sha256:forged");
        assert_eq!(
            economic_variants_page(&root, 0, 8).unwrap_err(),
            BAD_ECONOMICS
        );
        let mut root = detailed_economics_test_root();
        root["computed"]["folds"][0]["candidates"][0]["train_summary"]["fees_exact"] =
            json!("not_a_decimal");
        assert_eq!(
            economic_variants_page(&root, 0, 8).unwrap_err(),
            BAD_ECONOMICS
        );
        let mut root = detailed_economics_test_root();
        root["computed"]["folds"][0]["stress"][1]["id"] = json!("unknown_costs");
        assert_eq!(
            economic_variants_page(&root, 0, 8).unwrap_err(),
            BAD_ECONOMICS
        );
    }

    #[test]
    fn compact_projection_fits_edge_at_four_folds_eight_candidates() {
        let decimal = "9".repeat(29);
        let economics = json!({
            "final_nav_exact":decimal,
            "net_pnl_exact":decimal,
            "fees_exact":decimal,
            "return_fraction":999_999_999.1234567,
            "max_drawdown_fraction":0.9999999999999999,
            "trades":32_768,
        });
        let candidates = (0..8).map(|index| json!({
            "id":if index == 0 { "base".to_owned() } else { format!("candidate_{index:022}") },
            "train_net_pnl_exact":decimal,
            "train_max_drawdown_fraction":0.9999999999999999,
        })).collect::<Vec<_>>();
        let stresses = ["fee_plus_5", "slip_plus_5", "joint_plus_10"]
            .iter()
            .map(|id| {
                json!({
                    "id":id,
                    "taker_fee_bps":999_999_999.1234567,
                    "slippage_bps":999_999_999.1234567,
                    "oos_summary":economics,
                })
            })
            .collect::<Vec<_>>();
        let folds = (0..4)
            .map(|index| {
                json!({
                    "fold_index":index,
                    "train_start_index":10,
                    "train_end_index":8_000,
                    "oos_start_index":8_000,
                    "oos_end_index":8_192,
                    "selected_id":"base",
                    "candidates":candidates,
                    "selected_train_summary":economics,
                    "selected_oos_summary":economics,
                    "buy_hold_oos_summary":economics,
                    "cash_oos_return_fraction":0.0,
                    "stress":stresses,
                    "selection_uses_holdout":false,
                })
            })
            .collect::<Vec<_>>();
        let source = json!({
            "instrument":"LONG-BASE-INSTRUMENT-QUOTE",
            "timeframe_ms":60_000,
            "start_ms":1_000_000_000_000_u64,
            "end_ms":1_000_491_520_000_u64,
            "dataset_artifact":format!("sha256:{}", "b".repeat(64)),
            "dataset_hash":format!("sha256:{}", "c".repeat(64)),
            "economic_basis":{
                "product":"spot",
                "base_asset":"BASEASSET",
                "quote_currency":"QUOTEASSET",
                "historical_rules_verified":false,
                "historical_fees_verified":false,
            },
        });
        let root = json!({
            "primary":source,"secondary":source,
            "computed":{
                "mode":"expanding_walk_forward",
                "train_selection":"prefix_only",
                "fold_capital":"independent_10000_quote_each",
                "quote_currency":"QUOTEASSET",
                "fold_count":4,"candidate_count":8,"tested_candidate_count":8,
                "positive_oos_folds":4,"beat_buy_hold_folds":4,
                "statistical_significance":"not_evaluated",
                "folds":folds,
            },
        });
        let validation = compact_validation(&root).unwrap();
        assert_eq!(validation["folds"].as_array().unwrap().len(), 4);
        assert_eq!(
            validation["folds"][3]["candidates"]
                .as_array()
                .unwrap()
                .len(),
            8
        );
        let summary = bounded_response(json!({
            "view":"summary",
            "metadata":metadata("j".repeat(64).as_str(), "r".repeat(71).as_str(), None, &root),
            "validation":validation,
            "primary":compact_source(&root["primary"]).unwrap(),
            "secondary":compact_source(&root["secondary"]).unwrap(),
            "side_effects":"none","next_cursor":null,
        }))
        .unwrap();
        let summary_bytes = serde_json::to_vec(&summary).unwrap().len();
        assert!(
            summary_bytes <= 12_000,
            "worst P1-C1 summary is {summary_bytes} bytes"
        );
        let export = bounded_response(json!({
            "view":"export",
            "metadata":metadata("j".repeat(64).as_str(), "r".repeat(71).as_str(), None, &root),
            "validation":compact_validation(&root).unwrap(),
            "integrity":{
                "quality":"partial",
                "primary_source":{"artifact":source["dataset_artifact"],"dataset_hash":source["dataset_hash"],
                    "bar_count":8_192,"checksum_verified":true,"publication_time_verified":false},
                "secondary_source":{"artifact":source["dataset_artifact"],"dataset_hash":source["dataset_hash"],
                    "bar_count":8_192,"checksum_verified":true,"publication_time_verified":false},
                "fold_result_artifacts":(0..4).map(|_| format!("sha256:{}", "d".repeat(64))).collect::<Vec<_>>(),
                "semantic_reexecution_verified":true,
                "semantic_reexecution_windows_verified":4,
                "source_checksums_verified":true,
                "train_only_candidate_selection_verified":true,
                "all_candidate_scores_verified":true,
                "frozen_oos_cost_stress_verified":true,
                "historical_publication_verified":false,
                "statistical_significance_verified":false,
                "reason_code":null,
            },
            "side_effects":"none","trading_authority":false,
        })).unwrap();
        let export_bytes = serde_json::to_vec(&export).unwrap().len();
        assert!(
            export_bytes <= 12_000,
            "worst P1-C1 export is {export_bytes} bytes"
        );
    }

    fn replay() -> Value {
        json!({
            "code_version":"test",
            "score_start":1,"score_end":2,"hash":"sha256:example",
            "summary":{"trades":1},
            "trades":[{"side":"buy"}],
            "equity":[{"nav_exact":"10000"}],
        })
    }

    #[test]
    fn reader_rejects_manifest_without_the_exact_version_and_safe_effects() {
        for value in [
            json!({}),
            json!({"kind":"portfolio_validation"}),
            json!({"kind":"portfolio_backtest", "schema":"okx.research.spot-portfolio-validation/v1"}),
        ] {
            assert_eq!(checked_root(&value).unwrap_err(), BAD_ROOT);
        }
    }

    #[test]
    fn selected_fold_economics_refuses_fabricated_trades_or_unbounded_pages() {
        assert!(replay_shape(&replay()));
        let mut forged = replay();
        forged["summary"]["trades"] = json!(2);
        assert!(!replay_shape(&forged));
        let mut empty = replay();
        empty["equity"] = json!([]);
        assert!(!replay_shape(&empty));
        let mut huge = replay();
        huge["equity"] = Value::Array(vec![Value::Null; 8_193]);
        assert!(!replay_shape(&huge));
    }

    #[test]
    fn phase_counts_are_bounded_and_variants_are_not_faked() {
        let fold = json!({
            "train_start_index":1,
            "train_end_index":3,
            "oos_start_index":3,
            "oos_end_index":4,
            "selected_train_summary":{"trades":1},
            "selected_oos_summary":{"trades":2},
        });
        assert_eq!(
            phase_len(&fold, "selected_train", ResearchResultView::Equity),
            Ok(2)
        );
        assert_eq!(
            phase_len(&fold, "selected_oos", ResearchResultView::Equity),
            Ok(1)
        );
        assert_eq!(
            phase_len(&fold, "selected_oos", ResearchResultView::Trades),
            Ok(2)
        );
        assert_eq!(
            phase_len(&fold, "selected_oos", ResearchResultView::Variants).unwrap_err(),
            "PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED"
        );
    }

    #[test]
    fn signed_page_offsets_visit_only_requested_fold_and_reject_bad_leaf_links() {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let make_fold = |index| {
            let selected = replay();
            let stress = ["fee_plus_5", "slip_plus_5", "joint_plus_10"]
                .iter()
                .map(|id| json!({"id":id, "result":selected.clone()}))
                .collect::<Vec<_>>();
            json!({
                "fold_index":index,"selected_id":"base",
                "selected_train":selected.clone(),
                "selected_oos":selected.clone(),
                "buy_hold_oos":selected,
                "stress":stress,
            })
        };
        let folds = (0..2).map(make_fold).collect::<Vec<_>>();
        let ids = folds
            .iter()
            .map(|fold| store.publish_evidence(fold).unwrap().0)
            .collect::<Vec<_>>();
        let summaries = (0..2).map(|index| json!({
            "fold_index":index,"selected_id":"base",
            "train_start_index":1,"train_end_index":2,
            "oos_start_index":2,"oos_end_index":3,
            "selected_train_summary":{"trades":1},
            "selected_oos_summary":{"trades":1},
            "buy_hold_oos_summary":{"trades":1},
            "selected_train_hash":"sha256:example",
            "selected_oos_hash":"sha256:example",
            "buy_hold_oos_hash":"sha256:example",
            "stress":[
                {"id":"fee_plus_5","oos_hash":"sha256:example","oos_summary":{"trades":1}},
                {"id":"slip_plus_5","oos_hash":"sha256:example","oos_summary":{"trades":1}},
                {"id":"joint_plus_10","oos_hash":"sha256:example","oos_summary":{"trades":1}}
            ],
        })).collect::<Vec<_>>();
        let mut root = json!({"computed":{"folds":summaries},"fold_artifacts":ids});
        let signing_key = [37u8; 32];
        let (first_page, first_total) =
            paged_rows(&store, &root, ResearchResultView::Trades, 0, 1).unwrap();
        assert_eq!((first_page.len(), first_total), (1, 4));
        assert_eq!(first_page[0]["phase"], "selected_train");
        let token = cursor::Cursor::new("job", "root", "root", ResearchResultView::Trades, 1, None)
            .encode(&signing_key)
            .unwrap();
        let decoded = cursor::Cursor::decode(&token, &signing_key).unwrap();
        decoded
            .matches("job", "root", "root", ResearchResultView::Trades)
            .unwrap();
        assert_eq!(decoded.offset, 1);
        assert_eq!(
            decoded
                .matches("job", "root", "root", ResearchResultView::Equity)
                .unwrap_err(),
            "CURSOR_MISMATCH",
        );
        let signature_start = token.rfind('.').unwrap() + 1;
        let mut forged = token.into_bytes();
        forged[signature_start] = if forged[signature_start] == b'A' {
            b'B'
        } else {
            b'A'
        };
        assert_eq!(
            cursor::Cursor::decode(std::str::from_utf8(&forged).unwrap(), &signing_key)
                .unwrap_err(),
            "INVALID_CURSOR",
        );

        let (rows, total) =
            paged_rows(&store, &root, ResearchResultView::Trades, decoded.offset, 2).unwrap();
        assert_eq!(total, 4);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["fold_index"], 0);
        assert_eq!(rows[0]["phase"], "selected_oos");
        assert_eq!(rows[1]["fold_index"], 1);
        assert_eq!(rows[1]["phase"], "selected_train");
        let (last_page, last_total) =
            paged_rows(&store, &root, ResearchResultView::Trades, 3, 1).unwrap();
        assert_eq!((last_page.len(), last_total), (1, 4));
        assert_eq!(last_page[0]["fold_index"], 1);
        assert_eq!(last_page[0]["phase"], "selected_oos");
        let (empty_page, _) = paged_rows(&store, &root, ResearchResultView::Trades, 4, 1).unwrap();
        assert!(empty_page.is_empty());
        assert_eq!(
            paged_rows(&store, &root, ResearchResultView::Trades, 5, 1).unwrap_err(),
            "RESULT_CURSOR_OUT_OF_RANGE",
        );

        // A page referring to an absent leaf may not silently truncate or
        // fall through to an empty successful page.
        let saved = root["fold_artifacts"][1].clone();
        root["fold_artifacts"][1] = json!("sha256:deadbeef");
        assert!(paged_rows(&store, &root, ResearchResultView::Trades, 2, 1).is_err());
        // The cheap logical first page never accesses the broken second fold.
        assert_eq!(
            paged_rows(&store, &root, ResearchResultView::Trades, 0, 1)
                .unwrap()
                .0
                .len(),
            1,
        );
        root["fold_artifacts"][1] = saved;

        root["computed"]["folds"][0]["selected_oos_hash"] = json!("sha256:tampered");
        assert_eq!(
            paged_rows(&store, &root, ResearchResultView::Trades, 0, 1).unwrap_err(),
            BAD_ECONOMICS,
        );
    }
}
