//! Immutable P1-C1 portfolio walk-forward readback.
//!
//! The writer holds two SHA-pinned SPOT sources and one independently
//! initialized economic experiment per fold. A content-addressed root alone
//! does not prove the selection: Export must reexecute every candidate,
//! frozen OOS window, cash/buy-and-hold baseline and cost stress from the
//! original source bytes under Research's existing heavy resource lease.

use super::{
    AnalyticsService, cursor,
    pair_sources::PinnedPortEvidence,
    portfolio_contracts::{
        STRESS_IDS, ValidationFoldEvidence, ValidationFoldSummary, ValidationRoot,
        read_portfolio_leaf, replay_matches, stress_matches,
    },
    portfolio_validation, result_integrity,
};
use okx_research::{
    ResearchArtifactStore,
    portfolio_replay::{PortfolioReplayResult, PortfolioReplaySummary},
};
use okx_research_protocol::analytics::ResearchResultView;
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

fn metadata(
    job_id: &str,
    root_id: &str,
    expires_at_ms: Option<u64>,
    root: &ValidationRoot,
) -> Value {
    json!({
        "job_id":job_id,
        "result_id":root_id,
        "expires_at_ms":expires_at_ms,
        "schema":portfolio_validation::ROOT_SCHEMA,
        "quote_currency":root.computed.quote_currency,
        "folds":root.fold_artifacts.len(),
        "quality":"counterfactual_historical_publication_unverified",
        "trading_authority":false,
    })
}

fn checked_text(text: &str, max_len: usize) -> Result<&str, String> {
    if text.is_empty() || text.len() > max_len {
        return Err(BAD_ROOT.into());
    }
    Ok(text)
}

fn checked_number(number: f64) -> Result<f64, String> {
    if !number.is_finite() {
        return Err(BAD_ROOT.into());
    }
    Ok(number)
}

/// Stable bounded public projection; native immutable evidence remains intact.
fn compact_economics(summary: &PortfolioReplaySummary) -> Result<Value, String> {
    Ok(json!({
        "net_pnl_exact":checked_text(&summary.net_pnl_exact, 48)?,
        "return_fraction":checked_number(summary.return_fraction)?,
        "max_drawdown_fraction":checked_number(summary.max_drawdown_fraction)?,
        "trades":summary.trades,
    }))
}

fn compact_source(source: &PinnedPortEvidence) -> Result<Value, String> {
    let pair = okx_research::economics::SpotPair::from_instrument(&source.instrument)
        .map_err(|_| BAD_ROOT)?;
    Ok(json!({
        "instrument":checked_text(&source.instrument, 128)?,
        "timeframe_ms":source.timeframe_ms,
        "start_ms":source.start_ms,
        "end_ms":source.end_ms,
        "dataset_artifact":source.dataset_artifact,
        "dataset_hash":source.dataset_hash,
        "economic_basis":{
            "product":source.economic_basis.product(),
            "base_asset":checked_text(&pair.base_asset, 32)?,
            "quote_currency":checked_text(source.economic_basis.quote_currency(), 32)?,
            "historical_rules_verified":false,
            "historical_fees_verified":false,
        },
    }))
}

fn compact_validation(root: &ValidationRoot) -> Result<Value, String> {
    let computed = &root.computed;
    let candidate_count = computed.candidate_count;
    if !(2..=MAX_FOLDS).contains(&computed.folds.len()) || !(2..=8).contains(&candidate_count) {
        return Err(BAD_ROOT.into());
    }
    let mut folds = Vec::with_capacity(computed.folds.len());
    for fold in &computed.folds {
        if fold.candidates.len() != candidate_count || fold.stress.len() != STRESS_IDS.len() {
            return Err(BAD_ROOT.into());
        }
        let mut ranked = Vec::with_capacity(fold.candidates.len());
        for candidate in &fold.candidates {
            ranked.push(json!({
                "id":checked_text(&candidate.id, 32)?,
                "train_net_pnl_exact":checked_text(&candidate.train_net_pnl_exact, 48)?,
                "train_max_drawdown_fraction":checked_number(candidate.train_max_drawdown_fraction)?,
            }));
        }
        let selected = checked_text(&fold.selected_id, 32)?;
        if !fold
            .candidates
            .iter()
            .any(|candidate| candidate.id == selected)
        {
            return Err(BAD_ROOT.into());
        }
        let mut scenarios = Vec::with_capacity(fold.stress.len());
        for (scenario, id) in fold.stress.iter().zip(STRESS_IDS) {
            if scenario.id != id {
                return Err(BAD_ROOT.into());
            }
            scenarios.push(json!({
                "id":id,
                "taker_fee_bps":checked_number(scenario.taker_fee_bps)?,
                "slippage_bps":checked_number(scenario.slippage_bps)?,
                "oos_summary":{
                    "net_pnl_exact":checked_text(&scenario.oos_summary.net_pnl_exact, 48)?,
                },
            }));
        }
        folds.push(json!({
            "fold_index":fold.fold_index,
            "train_start_index":fold.train_start_index,
            "train_end_index":fold.train_end_index,
            "oos_start_index":fold.oos_start_index,
            "oos_end_index":fold.oos_end_index,
            "selected_id":selected,
            "candidates":ranked,
            "selected_oos_summary":compact_economics(&fold.selected_oos_summary)?,
            "buy_hold_oos_summary":compact_economics(&fold.buy_hold_oos_summary)?,
            "cash_oos_return_fraction":checked_number(fold.cash_oos_return_fraction)?,
            "stress":scenarios,
            "selection_uses_holdout":fold.selection_uses_holdout,
        }));
    }
    Ok(json!({
        "projection":"okx.research.spot-portfolio-validation-compact/v1",
        "mode":computed.mode,
        "train_selection":computed.train_selection,
        "fold_capital":computed.fold_capital,
        "quote_currency":checked_text(&computed.quote_currency, 32)?,
        "fold_count":computed.fold_count,
        "candidate_count":candidate_count,
        "tested_candidate_count":computed.tested_candidate_count,
        "positive_oos_folds":computed.positive_oos_folds,
        "beat_buy_hold_folds":computed.beat_buy_hold_folds,
        "statistical_significance":computed.statistical_significance,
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

/// Validate exact monetary strings without a JSON round trip.
fn full_economics(summary: &PortfolioReplaySummary) -> Result<&PortfolioReplaySummary, String> {
    for decimal in [
        &summary.initial_nav_exact,
        &summary.final_cash_exact,
        &summary.final_primary_base_exact,
        &summary.final_secondary_base_exact,
        &summary.final_nav_exact,
        &summary.net_pnl_exact,
        &summary.fees_exact,
        &summary.turnover_exact,
    ] {
        if decimal.len() > 48 || decimal.parse::<rust_decimal::Decimal>().is_err() {
            return Err(BAD_ECONOMICS.into());
        }
    }
    Ok(summary)
}

/// P1-C2 detailed economic audit without any new request or enum variant.
/// `variants` is the existing typed Research result view. A page materializes
/// at most eight root-bound rows, never hydrating all large ledger leaves.
/// `Export` remains the separate, full SHA/source/semantic proof operation.
fn economic_variants_page(
    root: &ValidationRoot,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, usize), String> {
    let folds = &root.computed.folds;
    let references = &root.fold_artifacts;
    let candidate_count = root.computed.candidate_count;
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
        let candidates = &fold.candidates;
        let stresses = &fold.stress;
        if candidates.len() != candidate_count
            || stresses.len() != 3
            || fold.fold_index != fold_index
            || fold.selection_uses_holdout
        {
            return Err(BAD_ROOT.into());
        }
        let selected_id = checked_text(&fold.selected_id, 32)?;
        let fold_evidence = references[fold_index].as_str();
        let train_window = json!({
            "start_index":fold.train_start_index,
            "end_index":fold.train_end_index,
        });
        let oos_window = json!({
            "start_index":fold.oos_start_index,
            "end_index":fold.oos_end_index,
        });
        let mut ids = std::collections::BTreeSet::new();
        let mut winner = None;
        for candidate in candidates {
            let id = checked_text(&candidate.id, 32)?;
            if !ids.insert(id) {
                return Err(BAD_ECONOMICS.into());
            }
            let hash = checked_sha256(&candidate.train_hash)?;
            if id == selected_id {
                if candidate.train_summary != fold.selected_train_summary
                    || candidate.train_hash != fold.selected_train_hash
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
                    "summary":full_economics(&candidate.train_summary)?,
                }));
            }
            ordinal += 1;
        }
        if winner.is_none() {
            return Err(BAD_ECONOMICS.into());
        }
        for (kind, summary, hash) in [
            (
                "selected_oos",
                &fold.selected_oos_summary,
                &fold.selected_oos_hash,
            ),
            (
                "buy_hold_oos",
                &fold.buy_hold_oos_summary,
                &fold.buy_hold_oos_hash,
            ),
        ] {
            let replay_hash = checked_sha256(hash)?;
            if (offset..end).contains(&ordinal) {
                rows.push(json!({
                    "kind":kind,
                    "fold_index":fold_index,
                    "selected_id":selected_id,
                    "window":oos_window,
                    "replay_hash":replay_hash,
                    "evidence_artifact":fold_evidence,
                    "summary":full_economics(summary)?,
                    "benchmark_weights_bps":if kind == "buy_hold_oos" {
                        Some([5_000_u16, 5_000_u16])
                    } else { None },
                }));
            }
            ordinal += 1;
        }
        let cash = checked_number(fold.cash_oos_return_fraction)?;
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
        for (stress, expected_id) in stresses.iter().zip(STRESS_IDS) {
            if stress.id != expected_id {
                return Err(BAD_ECONOMICS.into());
            }
            let replay_hash = checked_sha256(&stress.oos_hash)?;
            if (offset..end).contains(&ordinal) {
                rows.push(json!({
                    "kind":"stress_oos",
                    "fold_index":fold_index,
                    "selected_id":selected_id,
                    "scenario_id":expected_id,
                    "window":oos_window,
                    "taker_fee_bps":checked_number(stress.taker_fee_bps)?,
                    "slippage_bps":checked_number(stress.slippage_bps)?,
                    "replay_hash":replay_hash,
                    "evidence_artifact":fold_evidence,
                    "summary":full_economics(&stress.oos_summary)?,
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

#[derive(Clone, Copy)]
enum Phase {
    Train,
    Oos,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Self::Train => "selected_train",
            Self::Oos => "selected_oos",
        }
    }

    fn result(self, fold: &ValidationFoldEvidence) -> &PortfolioReplayResult {
        match self {
            Self::Train => &fold.selected_train,
            Self::Oos => &fold.selected_oos,
        }
    }
}

fn phase_len(
    fold: &ValidationFoldSummary,
    phase: Phase,
    view: ResearchResultView,
) -> Result<usize, String> {
    let (summary, start, end) = match phase {
        Phase::Train => (
            &fold.selected_train_summary,
            fold.train_start_index,
            fold.train_end_index,
        ),
        Phase::Oos => (
            &fold.selected_oos_summary,
            fold.oos_start_index,
            fold.oos_end_index,
        ),
    };
    let count = match view {
        ResearchResultView::Trades => summary.trades,
        ResearchResultView::Equity => end.checked_sub(start).ok_or(BAD_ROOT)?,
        _ => return Err("PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED".into()),
    };
    if count > 4 * 8_192 || (count == 0 && view != ResearchResultView::Trades) {
        return Err("PORTFOLIO_VALIDATION_RESULT_ROWS_LIMIT".into());
    }
    Ok(count)
}

/// Only the requested fold is hydrated for pages; Export checks every fold.
fn checked_fold_at(
    store: &ResearchArtifactStore,
    root: &ValidationRoot,
    index: usize,
) -> Result<ValidationFoldEvidence, String> {
    let id = root.fold_artifacts.get(index).ok_or(BAD_ROOT)?;
    let fold: ValidationFoldEvidence = read_portfolio_leaf(store, id)?;
    let expected = root.computed.folds.get(index).ok_or(BAD_ROOT)?;
    if fold.fold_index != index
        || fold.selected_id != expected.selected_id
        || !replay_matches(
            &fold.selected_train,
            &expected.selected_train_summary,
            &expected.selected_train_hash,
            expected.train_start_index,
            expected.train_end_index,
        )
        || !replay_matches(
            &fold.selected_oos,
            &expected.selected_oos_summary,
            &expected.selected_oos_hash,
            expected.oos_start_index,
            expected.oos_end_index,
        )
        || !replay_matches(
            &fold.buy_hold_oos,
            &expected.buy_hold_oos_summary,
            &expected.buy_hold_oos_hash,
            expected.oos_start_index,
            expected.oos_end_index,
        )
        || !stress_matches(
            &fold.stress,
            &expected.stress,
            expected.oos_start_index,
            expected.oos_end_index,
        )
    {
        return Err(BAD_ECONOMICS.into());
    }
    Ok(fold)
}

/// The cursor indexes the logical concatenation of fold/phase rows, but only
/// the SHA leaf containing the *requested page* is read. This avoids building
/// a large cross-fold vector on every cheap paginated MCP read.
fn paged_rows(
    store: &ResearchArtifactStore,
    root: &ValidationRoot,
    view: ResearchResultView,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, usize), String> {
    if !matches!(
        view,
        ResearchResultView::Trades | ResearchResultView::Equity
    ) {
        return Err("PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED".into());
    }
    let summaries = &root.computed.folds;
    let mut total = 0usize;
    for fold in summaries {
        for phase in [Phase::Train, Phase::Oos] {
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
    let mut cache: Option<(usize, ValidationFoldEvidence)> = None;
    for (fold_index, fold) in summaries.iter().enumerate() {
        for phase in [Phase::Train, Phase::Oos] {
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
            let result = phase.result(saved);
            let actual = if view == ResearchResultView::Trades {
                result.trades.len()
            } else {
                result.equity.len()
            };
            if actual != count {
                return Err(BAD_ECONOMICS.into());
            }
            for index in skip..skip + need {
                let row = if view == ResearchResultView::Trades {
                    json!(&result.trades[index])
                } else {
                    json!(&result.equity[index])
                };
                rows.push(json!({
                    "fold_index":fold_index,
                    "phase":phase.label(),
                    "index":index,
                    "row":row,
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
    root: &ValidationRoot,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    root.validate()?;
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
                "primary":compact_source(&root.primary)?,
                "secondary":compact_source(&root.secondary)?,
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
            root.require_revisions()?;
            let primary = result_integrity::checked_typed_port(&service.artifacts, &root.primary)?;
            let secondary =
                result_integrity::checked_typed_port(&service.artifacts, &root.secondary)?;
            let fresh =
                portfolio_validation::recompute(&service.artifacts, &root.request, || false)?;
            let count = root.fold_artifacts.len();
            if fresh.summary != root.computed || fresh.fold_evidence.len() != count {
                return Err(BAD_REEXECUTION.into());
            }
            for (index, expected) in fresh.fold_evidence.iter().enumerate() {
                let stored = checked_fold_at(&service.artifacts, root, index)?;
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
                    "fold_result_artifacts":root.fold_artifacts,
                    "semantic_reexecution_verified":true,
                    "operation_revisions_verified":true,
                    "operation_revisions":root.operation_revisions,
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
                    "primary_dataset_artifact":root.primary.dataset_artifact,
                    "primary_dataset_hash":root.primary.dataset_hash,
                    "secondary_dataset_artifact":root.secondary.dataset_artifact,
                    "secondary_dataset_hash":root.secondary.dataset_hash,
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

    fn source(instrument: &str) -> Value {
        let pair = okx_research::economics::SpotPair::from_instrument(instrument).unwrap();
        json!({"instrument":instrument,"timeframe_ms":60_000,"start_ms":0,"end_ms":491_520_000,
            "dataset_artifact":format!("sha256:{}", "b".repeat(64)),"dataset_hash":format!("sha256:{}", "c".repeat(64)),
            "economic_basis":super::super::economic_basis::EconomicBasis::spot(pair)})
    }

    fn fixture_root(folds: Vec<Value>, ids: Vec<Value>, source: Value, count: usize) -> Value {
        // These are pure paging/size fixtures, not admitted Research requests.
        let quote = source["economic_basis"]["quote_currency"].clone();
        json!({"kind":"portfolio_validation","schema":portfolio_validation::ROOT_SCHEMA,"producer":null,
            "request":{"action":"portfolio_anchor_transfer","idempotency_key":"fixture","anchor":{"job_id":"fixture","result_id":format!("sha256:{}", "a".repeat(64))},"targets":[]},
            "primary":source,"secondary":source,"fold_artifacts":ids,
            "computed":{"schema":"okx.research.spot-portfolio-validation-computed/v1","primary":source,"secondary":source,
                "quote_currency":quote,"warmup_bars":1,"folds":folds,"fold_count":folds.len(),"candidate_count":count,"tested_candidate_count":count,
                "positive_oos_folds":0,"beat_buy_hold_folds":0,"mode":"expanding_walk_forward","train_selection":"prefix_only",
                "fold_capital":"independent_10000_quote_each","statistical_significance":"not_evaluated","historical_publication_verified":false,"side_effects":"none","trading_authority":false},
            "data_mode":"counterfactual","historical_publication_verified":false,"semantic_reexecution_supported":true,"trading_authority":false,"side_effects":"none"})
    }

    fn decode(root: &Value) -> ValidationRoot {
        serde_json::from_value(root.clone()).unwrap()
    }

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
                    "selected_id":"base","selection_uses_holdout":false,"selection_basis":"train_net_pnl_desc_drawdown_asc_id_asc",
                    "candidates":candidates,
                    "selected_train_hash":hash,"selected_train_summary":summary,
                    "selected_oos_hash":hash,"selected_oos_summary":summary,
                    "buy_hold_oos_hash":hash,"buy_hold_oos_summary":summary,
                    "cash_oos_return_fraction":0.0,"stress":stresses,
                })
            })
            .collect::<Vec<_>>();
        fixture_root(
            folds,
            (0..4)
                .map(|index| json!(format!("sha256:{index:064x}")))
                .collect(),
            source("BTC-USDT"),
            8,
        )
    }

    #[test]
    fn economic_variants_are_small_full_fidelity_and_signed_across_folds() {
        let root = detailed_economics_test_root();
        let signing_key = [59u8; 32];
        let mut offset = 0;
        let mut pages = 0;
        loop {
            let (rows, total) = economic_variants_page(&decode(&root), offset, 8).unwrap();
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
                "metadata":metadata("j".repeat(64).as_str(), "r".repeat(71).as_str(), None, &decode(&root)),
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
            economic_variants_page(&decode(&root), 57, 8).unwrap_err(),
            "RESULT_CURSOR_OUT_OF_RANGE",
        );
        root["computed"]["folds"][0]["candidates"][1]["id"] = json!("base");
        assert_eq!(
            economic_variants_page(&decode(&root), 0, 8).unwrap_err(),
            BAD_ECONOMICS
        );
        let mut root = detailed_economics_test_root();
        root["computed"]["folds"][0]["selected_train_hash"] = json!("sha256:forged");
        assert_eq!(
            economic_variants_page(&decode(&root), 0, 8).unwrap_err(),
            BAD_ECONOMICS
        );
        let mut root = detailed_economics_test_root();
        root["computed"]["folds"][0]["candidates"][0]["train_summary"]["fees_exact"] =
            json!("not_a_decimal");
        assert_eq!(
            economic_variants_page(&decode(&root), 0, 8).unwrap_err(),
            BAD_ECONOMICS
        );
        let mut root = detailed_economics_test_root();
        root["computed"]["folds"][0]["stress"][1]["id"] = json!("unknown_costs");
        assert_eq!(
            economic_variants_page(&decode(&root), 0, 8).unwrap_err(),
            BAD_ECONOMICS
        );
    }

    #[test]
    fn compact_projection_fits_edge_at_four_folds_eight_candidates() {
        let decimal = "9".repeat(29);
        let hash = format!("sha256:{}", "a".repeat(64));
        let mut economics =
            detailed_economics_test_root()["computed"]["folds"][0]["selected_train_summary"]
                .clone();
        for field in ["final_nav_exact", "net_pnl_exact", "fees_exact"] {
            economics[field] = json!(decimal);
        }
        let candidates = (0..8).map(|index| json!({
            "id":if index == 0 { "base".to_owned() } else { format!("candidate_{index:022}") },
            "train_net_pnl_exact":decimal,
            "train_max_drawdown_fraction":0.9999999999999999,"train_hash":hash,"train_summary":economics,
        })).collect::<Vec<_>>();
        let stresses = ["fee_plus_5", "slip_plus_5", "joint_plus_10"]
            .iter()
            .map(|id| {
                json!({
                    "id":id,
                    "taker_fee_bps":999_999_999.1234567,
                    "slippage_bps":999_999_999.1234567,
                    "oos_summary":economics,"oos_hash":hash,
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
                    "selected_train_summary":economics,"selected_train_hash":hash,"selected_oos_hash":hash,"buy_hold_oos_hash":hash,"selection_basis":"train_net_pnl_desc_drawdown_asc_id_asc",
                    "selected_oos_summary":economics,
                    "buy_hold_oos_summary":economics,
                    "cash_oos_return_fraction":0.0,
                    "stress":stresses,
                    "selection_uses_holdout":false,
                })
            })
            .collect::<Vec<_>>();
        let source = source(&format!("{}-{}", "B".repeat(32), "Q".repeat(32)));
        let root = fixture_root(
            folds,
            (0..4)
                .map(|index| json!(format!("sha256:{index:064x}")))
                .collect(),
            source.clone(),
            8,
        );
        let root = decode(&root);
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
            "primary":compact_source(&root.primary).unwrap(),
            "secondary":compact_source(&root.secondary).unwrap(),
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
        let mut summary =
            detailed_economics_test_root()["computed"]["folds"][0]["selected_train_summary"]
                .clone();
        summary["trades"] = json!(1);
        json!({
            "code_version":okx_research::portfolio_replay::PORTFOLIO_REPLAY_VERSION,
            "score_start":1,"score_end":2,"hash":format!("sha256:{}", "a".repeat(64)),
            "summary":summary,
            "trades":[{"time_ms":60_000,"asset_index":0,"side":"buy","quantity_exact":"1","execution_price_exact":"100","notional_exact":"100","fee_exact":"1","reason":"fixture"}],
            "equity":[{"time_ms":120_000,"cash_exact":"9900","primary_base_exact":"1","secondary_base_exact":"0","nav_exact":"10000","drawdown_fraction":0.0}],
        })
    }

    #[test]
    fn reader_rejects_manifest_without_the_exact_version_and_safe_effects() {
        for value in [
            json!({}),
            json!({"kind":"portfolio_validation"}),
            json!({"kind":"portfolio_backtest", "schema":"okx.research.spot-portfolio-validation/v1"}),
        ] {
            assert!(serde_json::from_value::<ValidationRoot>(value).is_err());
        }
    }

    #[test]
    fn selected_fold_economics_refuses_fabricated_trades_or_unbounded_pages() {
        let replay: PortfolioReplayResult = serde_json::from_value(replay()).unwrap();
        let summary = replay.summary.clone();
        let hash = replay.hash.clone();
        assert!(replay_matches(&replay, &summary, &hash, 1, 2));
        let mut forged = replay.clone();
        forged.summary.trades = 2;
        assert!(!replay_matches(&forged, &summary, &hash, 1, 2));
        let mut empty = replay.clone();
        empty.equity.clear();
        assert!(!replay_matches(&empty, &summary, &hash, 1, 2));
        let mut huge = replay;
        huge.equity = vec![huge.equity[0].clone(); 8_193];
        assert!(!replay_matches(&huge, &summary, &hash, 1, 2));
    }

    #[test]
    fn phase_counts_are_bounded_and_variants_are_not_faked() {
        let root = decode(&detailed_economics_test_root());
        let mut fold = root.computed.folds[0].clone();
        fold.train_start_index = 1;
        fold.train_end_index = 3;
        fold.oos_start_index = 3;
        fold.oos_end_index = 4;
        fold.selected_train_summary.trades = 1;
        fold.selected_oos_summary.trades = 2;
        assert_eq!(
            phase_len(&fold, Phase::Train, ResearchResultView::Equity),
            Ok(2)
        );
        assert_eq!(
            phase_len(&fold, Phase::Oos, ResearchResultView::Equity),
            Ok(1)
        );
        assert_eq!(
            phase_len(&fold, Phase::Oos, ResearchResultView::Trades),
            Ok(2)
        );
        assert_eq!(
            phase_len(&fold, Phase::Oos, ResearchResultView::Variants).unwrap_err(),
            "PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED"
        );
    }

    #[test]
    fn signed_page_offsets_visit_only_requested_fold_and_reject_bad_leaf_links() {
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let train = replay();
        let mut oos = train.clone();
        oos["score_start"] = json!(2);
        oos["score_end"] = json!(3);
        let stress = STRESS_IDS
            .iter()
            .map(|id| json!({"id":id,"result":oos}))
            .collect::<Vec<_>>();
        let mut ids = Vec::new();
        let mut summaries = Vec::new();
        let detailed = detailed_economics_test_root();
        for index in 0..2 {
            let leaf = json!({"fold_index":index,"selected_id":"base","selected_train":train,
                "selected_oos":oos,"buy_hold_oos":oos,"stress":stress});
            ids.push(json!(store.publish_evidence(&leaf).unwrap().0));
            let mut fold = detailed["computed"]["folds"][index].clone();
            fold["train_start_index"] = json!(1);
            fold["train_end_index"] = json!(2);
            fold["oos_start_index"] = json!(2);
            fold["oos_end_index"] = json!(3);
            for field in [
                "selected_train_summary",
                "selected_oos_summary",
                "buy_hold_oos_summary",
            ] {
                fold[field] = train["summary"].clone();
            }
            for item in fold["stress"].as_array_mut().unwrap() {
                item["oos_summary"] = oos["summary"].clone();
            }
            summaries.push(fold);
        }
        let mut root = decode(&fixture_root(summaries, ids, source("BTC-USDT"), 8));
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
        let saved = root.fold_artifacts[1].clone();
        root.fold_artifacts[1] =
            okx_research::ArtifactId::try_from(format!("sha256:{}", "f".repeat(64))).unwrap();
        assert!(paged_rows(&store, &root, ResearchResultView::Trades, 2, 1).is_err());
        // The cheap logical first page never accesses the broken second fold.
        assert_eq!(
            paged_rows(&store, &root, ResearchResultView::Trades, 0, 1)
                .unwrap()
                .0
                .len(),
            1,
        );
        root.fold_artifacts[1] = saved;

        root.computed.folds[0].selected_oos_hash = format!("sha256:{}", "f".repeat(64));
        assert_eq!(
            paged_rows(&store, &root, ResearchResultView::Trades, 0, 1).unwrap_err(),
            BAD_ECONOMICS,
        );
    }
}
