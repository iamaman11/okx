//! Immutable P1-C1 portfolio walk-forward readback.
//!
//! The writer holds two SHA-pinned SPOT sources and one independently
//! initialized economic experiment per fold. A content-addressed root alone
//! does not prove the selection: Export must reexecute every candidate,
//! frozen OOS window, cash/buy-and-hold baseline and cost stress from the
//! original source bytes under Research's existing heavy resource lease.

use super::{
    AnalyticsService, cursor, portfolio_validation, result::read_verified_result, result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::{ResearchRequest, ResearchResultView};
use serde_json::{Value, json};

const BAD_ROOT: &str = "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID";
const BAD_ECONOMICS: &str = "PORTFOLIO_VALIDATION_RESULT_ECONOMIC_MISMATCH";
const BAD_REEXECUTION: &str = "PORTFOLIO_VALIDATION_RESULT_SEMANTIC_REEXECUTION_MISMATCH";
const MAX_FOLDS: usize = 4;
const MAX_PAGE: usize = 20;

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
            Ok(json!({
                "view":"summary",
                "metadata":metadata,
                "validation":root["computed"],
                "primary":root["primary"],
                "secondary":root["secondary"],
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
            if fresh.summary != root["computed"] || fresh.fold_evidence.len() != count {
                return Err(BAD_REEXECUTION.into());
            }
            for (index, expected) in fresh.fold_evidence.iter().enumerate() {
                let stored = checked_fold_at(&service.artifacts, root, index)?;
                if &stored != expected {
                    return Err(BAD_REEXECUTION.into());
                }
            }
            Ok(json!({
                "view":"export",
                "metadata":metadata,
                "validation":root["computed"],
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
        ResearchResultView::Variants => Err("PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
