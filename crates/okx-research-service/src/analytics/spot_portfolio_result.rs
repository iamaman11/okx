//! Small, signed pages over immutable portfolio fill/mark artifacts.
//! A complete SHA check is not a semantic rerun or venue publication proof.
use super::{cursor, result::read_verified_result, result_integrity, spot_portfolio};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::ResearchResultView;
use serde_json::{Value, json};

const INVALID: &str = "PORTFOLIO_RESULT_MANIFEST_INVALID";

pub(super) struct Page<'a> {
    pub root_id: &'a str,
    pub cursor: Option<&'a cursor::Cursor>,
    pub limit: u16,
    pub signing_key: &'a [u8],
}

fn checked_root(root: &Value) -> Result<(), String> {
    if root["kind"] != "spot_portfolio_backtest"
        || root["schema"] != spot_portfolio::RESULT_SCHEMA
        || root["ledger_schema"] != okx_research::spot_portfolio::SPOT_PORTFOLIO_VERSION
        || root["data_mode"] != "counterfactual"
        || root["join"] != "exact_closed"
        || root["quality"] != "counterfactual_next_open_no_publication_time_proof"
        || root["source_proof"] != "immutable_sha256_verified_not_publication_time"
        || root["side_effects"] != "none"
        || root["publication_time_verified"] != false
        || root["historical_publication_verified"] != false
        || root["semantic_reexecution_verified"] != false
        || root["trading_authority"] != false
        || root["summary"]["trading_authority"] != false
        || root["summary"]["historical_publication_verified"] != false
        || root["summary"]["cash_conservation_verified"] != true
        || root["spec"]["primary_instrument"] != root["primary"]["instrument"]
        || root["spec"]["secondary_instrument"] != root["secondary"]["instrument"]
        || root["spec"]["timeframe_ms"] != root["primary"]["timeframe_ms"]
        || root["primary"]["timeframe_ms"] != root["secondary"]["timeframe_ms"]
        || root["primary"]["start_ms"] != root["secondary"]["start_ms"]
        || root["primary"]["end_ms"] != root["secondary"]["end_ms"]
        || root["spec"]["initial_cash_exact"] != root["summary"]["initial_cash_exact"]
        || root["total_marks"]
            .as_u64()
            .is_none_or(|n| !(2..=20_000).contains(&n))
        || root["total_fills"].as_u64().is_none_or(|n| n > 64)
        || root["equity_artifact"].as_str().is_none()
        || root["fills_artifact"].as_str().is_none()
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn checked_rows(
    store: &ResearchArtifactStore,
    root: &Value,
    key: &str,
    count: &str,
) -> Result<Vec<Value>, String> {
    let id = root[key].as_str().ok_or(INVALID)?;
    let rows = read_verified_result(store, id)?;
    let rows = rows.as_array().ok_or(INVALID)?;
    if rows.len() as u64 != root[count].as_u64().ok_or(INVALID)? {
        return Err(INVALID.into());
    }
    if key == "equity_artifact" {
        let interval = root["primary"]["timeframe_ms"].as_u64().ok_or(INVALID)?;
        let start = root["primary"]["start_ms"].as_u64().ok_or(INVALID)?;
        let end = root["primary"]["end_ms"].as_u64().ok_or(INVALID)?;
        if end
            .checked_sub(start)
            .and_then(|span| span.checked_div(interval))
            != Some(rows.len() as u64)
            || rows.last().map(|row| &row["equity_exact"])
                != Some(&root["summary"]["ending_equity_exact"])
        {
            return Err(INVALID.into());
        }
        for (index, row) in rows.iter().enumerate() {
            if row["reconciled"] != true
                || row["closed_ms"].as_u64()
                    != (index as u64 + 1)
                        .checked_mul(interval)
                        .and_then(|n| start.checked_add(n))
                || [
                    "cash_exact",
                    "primary_base_exact",
                    "secondary_base_exact",
                    "equity_exact",
                ]
                .into_iter()
                .any(|field| row[field].as_str().is_none())
            {
                return Err(INVALID.into());
            }
        }
    } else {
        let start = root["primary"]["start_ms"].as_u64().ok_or(INVALID)?;
        let end = root["primary"]["end_ms"].as_u64().ok_or(INVALID)?;
        let interval = root["primary"]["timeframe_ms"].as_u64().ok_or(INVALID)?;
        for row in rows {
            let time = row["execution_ms"].as_u64().ok_or(INVALID)?;
            if time < start.saturating_add(interval)
                || time >= end
                || (time - start) % interval != 0
                || !(row["side"] == "buy" || row["side"] == "sell")
                || !(row["instrument"] == root["primary"]["instrument"]
                    || row["instrument"] == root["secondary"]["instrument"])
                || [
                    "quantity_exact",
                    "execution_price_exact",
                    "fee_exact",
                    "slippage_cost_exact",
                ]
                .into_iter()
                .any(|field| row[field].as_str().is_none())
            {
                return Err(INVALID.into());
            }
        }
    }
    Ok(rows.clone())
}

pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    result_id: &str,
    expires_at_ms: Option<u64>,
    root: &Value,
    page: Page<'_>,
    view: ResearchResultView,
) -> Result<Value, String> {
    checked_root(root)?;
    match view {
        ResearchResultView::Summary => {
            if page.cursor.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            Ok(json!({
                "view":"summary", "schema":root["schema"], "job_id":job_id,
                "result_id":result_id, "expires_at_ms":expires_at_ms,
                "summary":root["summary"], "primary":root["primary"],
                "secondary":root["secondary"], "spec":root["spec"],
                "total_fills":root["total_fills"], "total_marks":root["total_marks"],
                "next_cursor":null,
            }))
        }
        ResearchResultView::Trades | ResearchResultView::Equity => {
            let (key, count) = if view == ResearchResultView::Trades {
                ("fills_artifact", "total_fills")
            } else {
                ("equity_artifact", "total_marks")
            };
            let rows = checked_rows(store, root, key, count)?;
            let offset = page.cursor.map_or(0, |token| token.offset);
            if offset >= rows.len() && (offset != 0 || !rows.is_empty()) {
                return Err("INVALID_CURSOR".into());
            }
            let end = rows.len().min(offset.saturating_add(page.limit as usize));
            let next_cursor = if end < rows.len() {
                Some(
                    cursor::Cursor::new(job_id, page.root_id, result_id, view, end, None)
                        .encode(page.signing_key)?,
                )
            } else {
                None
            };
            Ok(json!({
                "view":if view == ResearchResultView::Trades {"trades"} else {"equity"},
                "schema":root["schema"], "job_id":job_id, "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "rows":&rows[offset..end], "total_rows":rows.len(), "next_cursor":next_cursor,
                "quality":root["quality"], "trading_authority":false,
            }))
        }
        ResearchResultView::Export => {
            if page.cursor.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            let primary = result_integrity::checked_port(store, &root["primary"])?;
            let secondary = result_integrity::checked_port(store, &root["secondary"])?;
            // Both complete evidence trees are SHA re-read, not inferred from
            // a previously cached page. This does not prove semantic replay.
            checked_rows(store, root, "equity_artifact", "total_marks")?;
            checked_rows(store, root, "fills_artifact", "total_fills")?;
            Ok(json!({
                "view":"export", "schema":"okx.research.two-spot-portfolio-export/v1",
                "job_id":job_id, "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "summary":root["summary"], "spec":root["spec"],
                "source_artifacts":[primary,secondary],
                "equity_artifact":root["equity_artifact"],
                "fills_artifact":root["fills_artifact"],
                "total_marks":root["total_marks"], "total_fills":root["total_fills"],
                "integrity":{
                    "source_sha256_verified":true, "ledger_pages_sha256_verified":true,
                    "semantic_reexecution_verified":false,
                    "publication_time_verified":false,
                    "historical_publication_verified":false,
                    "cash_conservation_verified":true,
                    "trading_authority":false,
                    "side_effects":"none",
                },
                "next_cursor":null,
            }))
        }
        ResearchResultView::Variants => Err("PORTFOLIO_VARIANTS_NOT_APPLICABLE".into()),
    }
}
