//! Immutable P1-C2 transfer readback. The selected P1-C1 allocation is
//! frozen; each later SPOT pair starts a separate 10,000-quote cash ledger.
//! Cheap summaries/pages are SHA-root-bound but do not claim replay proof.
//! Export runs the full anchor and target semantic reconstruction under the
//! same Research heavy memory lease as P1-C1, never using live orders.

use super::{
    AnalyticsService, cursor,
    pair_sources::PinnedPortEvidence,
    portfolio_anchor_transfer,
    portfolio_contracts::{
        STRESS_IDS, TransferPeriodEvidence, TransferRoot, read_portfolio_leaf, replay_matches,
        stress_matches,
    },
    result_integrity,
};
use okx_research::{ResearchArtifactStore, portfolio_replay::PortfolioReplaySummary};
use okx_research_protocol::analytics::ResearchResultView;
use serde_json::{Value, json};

const BAD_ROOT: &str = "PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID";
const BAD_ECONOMICS: &str = "PORTFOLIO_ANCHOR_TRANSFER_RESULT_ECONOMIC_MISMATCH";
const BAD_REEXECUTION: &str = "PORTFOLIO_ANCHOR_TRANSFER_RESULT_SEMANTIC_REEXECUTION_MISMATCH";
const MAX_BARS: usize = 8_192;
const MAX_PAGE: usize = 20;
const MAX_RESPONSE_BYTES: usize = 11_000;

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

fn compact_economics(summary: &PortfolioReplaySummary) -> Result<Value, String> {
    Ok(json!({
        "final_nav_exact":checked_text(&summary.final_nav_exact, 48)?,
        "net_pnl_exact":checked_text(&summary.net_pnl_exact, 48)?,
        "fees_exact":checked_text(&summary.fees_exact, 48)?,
        "turnover_exact":checked_text(&summary.turnover_exact, 48)?,
        "return_fraction":checked_number(summary.return_fraction)?,
        "max_drawdown_fraction":checked_number(summary.max_drawdown_fraction)?,
        "trades":summary.trades,
    }))
}

fn compact_source(source: &PinnedPortEvidence) -> Result<Value, String> {
    Ok(json!({
        "instrument":checked_text(&source.instrument, 128)?,
        "dataset_artifact":source.dataset_artifact,
        "dataset_hash":source.dataset_hash,
        "quote_currency":checked_text(source.economic_basis.quote_currency(), 32)?,
        "historical_rules_verified":false,
        "historical_fees_verified":false,
    }))
}

fn compact_transfer(root: &TransferRoot) -> Result<Value, String> {
    let computed = &root.computed;
    let mut periods = Vec::new();
    for item in &computed.targets {
        if item.stress.len() != STRESS_IDS.len() {
            return Err(BAD_ROOT.into());
        }
        let mut scenarios = Vec::with_capacity(item.stress.len());
        for (scenario, expected) in item.stress.iter().zip(STRESS_IDS) {
            if scenario.id != expected {
                return Err(BAD_ROOT.into());
            }
            scenarios.push(json!({
                "id":expected,
                "taker_fee_bps":checked_number(scenario.taker_fee_bps)?,
                "slippage_bps":checked_number(scenario.slippage_bps)?,
                "net_pnl_exact":checked_text(&scenario.oos_summary.net_pnl_exact, 48)?,
            }));
        }
        periods.push(json!({
            "index":item.index,
            "start_ms":item.start_ms,
            "end_ms":item.end_ms,
            "scored_bars":item.scored_bars,
            "selected_id":item.selected_id,
            "primary":compact_source(&item.primary)?,
            "secondary":compact_source(&item.secondary)?,
            "selected":compact_economics(&item.selected_summary)?,
            "buy_hold":compact_economics(&item.buy_hold_summary)?,
            "cash_return_fraction":checked_number(item.cash_return_fraction)?,
            "stress":scenarios,
        }));
    }
    Ok(json!({
        "projection":"okx.research.spot-portfolio-transfer-compact/v1",
        "quote_currency":checked_text(&computed.quote_currency, 32)?,
        "target_count":computed.target_count,
        "positive_target_periods":computed.positive_target_periods,
        "beat_buy_hold_target_periods":computed.beat_buy_hold_target_periods,
        "selection":computed.selection,
        "target_selection_performed":false,
        "target_period_capital":computed.target_period_capital,
        "compounded_nav":null,
        "pooled_statistical_significance":false,
        "target_durations":computed.target_durations,
        "historical_publication_verified":false,
        "targets":periods,
    }))
}

fn metadata(job_id: &str, root_id: &str, expires_at_ms: Option<u64>, root: &TransferRoot) -> Value {
    json!({
        "job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "schema":portfolio_anchor_transfer::ROOT_SCHEMA,
        "quote_currency":root.computed.quote_currency,
        "target_count":root.computed.target_count,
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

fn checked_target_at(
    store: &ResearchArtifactStore,
    root: &TransferRoot,
    index: usize,
) -> Result<TransferPeriodEvidence, String> {
    let id = root.target_artifacts.get(index).ok_or(BAD_ROOT)?;
    let leaf: TransferPeriodEvidence = read_portfolio_leaf(store, id)?;
    let expected = root.computed.targets.get(index).ok_or(BAD_ROOT)?;
    let start = expected.score_start_index;
    let end = expected.score_end_index;
    if leaf.index != index
        || leaf.selected_id != root.anchor.selected_id
        || !replay_matches(
            &leaf.selected,
            &expected.selected_summary,
            &expected.selected_hash,
            start,
            end,
        )
        || !replay_matches(
            &leaf.buy_hold,
            &expected.buy_hold_summary,
            &expected.buy_hold_hash,
            start,
            end,
        )
        || !stress_matches(&leaf.stress, &expected.stress, start, end)
    {
        return Err(BAD_ECONOMICS.into());
    }
    Ok(leaf)
}

fn page_rows(
    store: &ResearchArtifactStore,
    root: &TransferRoot,
    view: ResearchResultView,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Value>, usize), String> {
    if !matches!(
        view,
        ResearchResultView::Trades | ResearchResultView::Equity
    ) {
        return Err("PORTFOLIO_ANCHOR_TRANSFER_RESULT_VIEW_UNSUPPORTED".into());
    }
    let periods = &root.computed.targets;
    let mut lengths = Vec::with_capacity(periods.len());
    let mut total = 0usize;
    for period in periods {
        let count = match view {
            ResearchResultView::Trades => period.selected_summary.trades,
            _ => period.scored_bars,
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
        let result = &leaf.selected;
        let actual = if view == ResearchResultView::Trades {
            result.trades.len()
        } else {
            result.equity.len()
        };
        if actual != count {
            return Err(BAD_ECONOMICS.into());
        }
        for index in skip..skip + take {
            let row = if view == ResearchResultView::Trades {
                json!(&result.trades[index])
            } else {
                json!(&result.equity[index])
            };
            rows.push(json!({
                "target_index":target_index,
                "phase":"selected",
                "index":index,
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
    root: &TransferRoot,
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
            bounded(json!({
                "view":"summary","metadata":metadata,
                "anchor":root.anchor,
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
            let periods = &root.computed.targets;
            for period in periods {
                // The SHA-pinned source IDs and dataset hashes already appear
                // in transfer.targets. Verify the underlying bytes without
                // duplicating eight full source manifests in this bounded
                // response; every pair is covered by the aggregate proof.
                result_integrity::checked_typed_port(&service.artifacts, &period.primary)?;
                result_integrity::checked_typed_port(&service.artifacts, &period.secondary)?;
            }
            // This reruns the entire referenced P1-C1 anchor (all candidate
            // folds, no future selection), and then every later selected,
            // buy/hold and frozen-cost scenario from the exact source bytes.
            let fresh =
                portfolio_anchor_transfer::recompute_transfer(service, &root.request, || false)?;
            if fresh.anchor != root.anchor
                || fresh.summary != root.computed
                || fresh.target_evidence.len() != periods.len()
            {
                return Err(BAD_REEXECUTION.into());
            }
            for (index, expected) in fresh.target_evidence.iter().enumerate() {
                let stored = checked_target_at(&service.artifacts, root, index)?;
                if &stored != expected {
                    return Err(BAD_REEXECUTION.into());
                }
            }
            bounded(json!({
                "view":"export","metadata":metadata,
                "anchor":root.anchor,
                "transfer":compact_transfer(root)?,
                "integrity":{
                    "quality":"partial",
                    "anchor_result_artifact":root.anchor.result_id,
                    "target_result_artifacts":root.target_artifacts,
                    "target_source_pairs_verified":periods.len(),
                    "source_checksums_verified":true,
                    "anchor_semantic_reexecution_verified":true,
                    "semantic_reexecution_verified":true,
                    "operation_revisions_verified":true,
                    "operation_revisions":fresh.operation_revisions,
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
            "code_version":okx_research::portfolio_replay::PORTFOLIO_REPLAY_VERSION,"score_start":1,"score_end":31,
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
            "trades":[{"time_ms":60_000,"asset_index":0,"side":"buy","quantity_exact":"10","execution_price_exact":"100","notional_exact":"1000","fee_exact":"1","reason":"test"}],
            "equity":(0..30).map(|index| json!({
                "time_ms":index * 60_000,"nav_exact":"10000","cash_exact":"9000","primary_base_exact":"10","secondary_base_exact":"0","drawdown_fraction":0.0,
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
        let source = |instrument: &str| {
            let pair = okx_research::economics::SpotPair::from_instrument(instrument).unwrap();
            json!({
                "instrument":instrument,"timeframe_ms":60_000,"start_ms":0,"end_ms":1_860_000,
                "dataset_artifact":format!("sha256:{}","b".repeat(64)),
                "dataset_hash":format!("sha256:{}","c".repeat(64)),
                "economic_basis":super::super::economic_basis::EconomicBasis::spot(pair),
            })
        };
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
                    "scored_bars":30,"selected_id":"base","primary":source("BTC-USDT"),"secondary":source("ETH-USDT"),
                    "start_ms":0,"end_ms":1_860_000,"raw_bars":31,"cash_return_fraction":0.0,"local_selection_performed":false,"initial_capital_quote":"10000",
                    "selected_hash":sha,"selected_summary":summary,
                    "buy_hold_hash":sha,"buy_hold_summary":summary,
                    "stress":[
                        {"id":"fee_plus_5","oos_hash":sha,"oos_summary":summary,"taker_fee_bps":10.0,"slippage_bps":5.0},
                        {"id":"slip_plus_5","oos_hash":sha,"oos_summary":summary,"taker_fee_bps":10.0,"slippage_bps":5.0},
                        {"id":"joint_plus_10","oos_hash":sha,"oos_summary":summary,"taker_fee_bps":10.0,"slippage_bps":5.0},
                    ],
                })
            })
            .collect::<Vec<_>>();
        let anchor_id = format!("sha256:{}", "a".repeat(64));
        let root = json!({
            "kind":"portfolio_anchor_transfer","schema":portfolio_anchor_transfer::ROOT_SCHEMA,"producer":null,
            "request":{"action":"portfolio_anchor_transfer","idempotency_key":"fixture","anchor":{"job_id":"job","result_id":anchor_id},"targets":[]},
            "anchor":{"selected_id":"base","job_id":"job","result_id":anchor_id,"last_fold_index":1,
                "primary_weights":{"on_true_bps":5000,"on_false_bps":0},"secondary_weights":{"on_true_bps":5000,"on_false_bps":0},
                "anchor_dataset_end_ms":0,"selection_basis":"last_fold_train_only"},
            "computed":{"targets":reports,"schema":"okx.research.spot-portfolio-anchor-transfer-computed/v1",
                "quote_currency":"USDT","target_count":2,"positive_target_periods":0,"beat_buy_hold_target_periods":0,
                "selection":"frozen_last_anchor_train_winner","target_selection_performed":false,"target_period_capital":"independent_10000_quote_each",
                "compounded_nav":null,"pooled_statistical_significance":false,"target_durations":"reported_individually_not_normalized",
                "historical_publication_verified":false,"trading_authority":false,"side_effects":"none"},
            "target_artifacts":ids,"data_mode":"counterfactual","historical_publication_verified":false,
            "semantic_reexecution_supported":true,"trading_authority":false,"side_effects":"none",
        });
        (temp, store, root)
    }

    #[test]
    fn target_pages_are_exact_signed_and_cross_only_requested_leaves() {
        let (_temp, store, root) = fixture_store();
        let mut root: TransferRoot = serde_json::from_value(root).unwrap();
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

        let original = root.target_artifacts[1].clone();
        root.target_artifacts[1] =
            okx_research::ArtifactId::try_from(format!("sha256:{}", "f".repeat(64))).unwrap();
        assert_eq!(
            page_rows(&store, &root, ResearchResultView::Equity, 0, 1)
                .unwrap()
                .0
                .len(),
            1
        );
        assert!(page_rows(&store, &root, ResearchResultView::Equity, 30, 1).is_err());
        root.target_artifacts[1] = original;
        root.computed.targets[0].selected_hash = format!("sha256:{}", "f".repeat(64));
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
            "timeframe_ms":60_000,"start_ms":0,"end_ms":1_860_000,
            "economic_basis":super::super::economic_basis::EconomicBasis::spot(
                okx_research::economics::SpotPair::from_instrument(&format!("{}-{long_quote}", "B".repeat(32))).unwrap()
            ),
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
        let root: TransferRoot = serde_json::from_value(root).unwrap();
        let display = compact_transfer(&root).unwrap();
        assert_eq!(display["targets"].as_array().unwrap().len(), 4);
        assert!(display["compounded_nav"].is_null());
        let projected = bounded(json!({
            "view":"summary",
            "metadata":metadata("j".repeat(64).as_str(),"r".repeat(71).as_str(),Some(u64::MAX),&root),
            "anchor":root.anchor,
            "transfer":display,"semantic_reexecution_verified":false,
            "side_effects":"none", "trading_authority":false,
            "next_cursor":null,
        }))
        .unwrap();
        assert!(serde_json::to_vec(&projected).unwrap().len() <= MAX_RESPONSE_BYTES);
        let export = bounded(json!({
            "view":"export",
            "metadata":metadata("j".repeat(64).as_str(),"r".repeat(71).as_str(),Some(u64::MAX),&root),
            "anchor":root.anchor,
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
            assert!(serde_json::from_value::<TransferRoot>(root).is_err());
        }
        let mut invalid_trades: okx_research::portfolio_replay::PortfolioReplayResult =
            serde_json::from_value(replay()).unwrap();
        let summary = invalid_trades.summary.clone();
        let hash = invalid_trades.hash.clone();
        assert!(replay_matches(&invalid_trades, &summary, &hash, 1, 31));
        invalid_trades.summary.trades = 3;
        assert!(!replay_matches(&invalid_trades, &summary, &hash, 1, 31));
        let mut invalid_equity: okx_research::portfolio_replay::PortfolioReplayResult =
            serde_json::from_value(replay()).unwrap();
        invalid_equity.equity.clear();
        assert!(!replay_matches(&invalid_equity, &summary, &hash, 1, 31));
    }
}
