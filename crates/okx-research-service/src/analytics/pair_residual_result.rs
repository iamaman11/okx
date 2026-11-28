//! Explicit, bounded presentation of a descriptive fixed-beta return model.
//! Neither source SHA nor a sample checksum proves complete semantic replay.
use super::{
    joint_result, pair_residual::PAIR_RESIDUAL_RESULT_SCHEMA, result::read_verified_result,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::ResearchResultView;
use serde_json::{Value, json};

fn checked_root(root: &Value) -> Result<(&Value, &Value), String> {
    if root["kind"] != "pair_return_residual"
        || root["schema"] != PAIR_RESIDUAL_RESULT_SCHEMA
        || root["data_mode"] != "counterfactual"
        || root["join"] != "exact_closed"
        || root["publication_time_verified"] != false
        || root["semantic_reexecution_verified"] != false
        || root["sample_scope"] != "first_50_decisions_only"
        || root["model"]["kind"] != "fixed_return_beta"
        || root["model"]["beta"]
            .as_f64()
            .is_none_or(|n| !n.is_finite() || n.abs() > 1_000.0)
        || root["summary"]["semantics"]
            != "descriptive_fixed_beta_return_residual_no_positions_or_trades"
        || root["summary"]["beta"] != root["model"]["beta"]
        || root["summary"]["primary_return_unit"] != "ratio"
        || root["summary"]["secondary_return_unit"] != "ratio"
        || root["summary"]["residual_unit"] != "ratio"
        || root["summary"]["beta_unit"] != "coefficient"
        || root["summary"]["beta_origin"] != "caller_assumption_unverified"
        || !root["summary"]["strategy_signal"].is_null()
        || !root["summary"]["position_model"].is_null()
        || !root["summary"]["trade_count"].is_null()
        || !root["summary"]["portfolio_pnl"].is_null()
    {
        return Err("PAIR_RESIDUAL_RESULT_MANIFEST_INVALID".into());
    }
    Ok((&root["primary"], &root["secondary"]))
}

fn bounded_sample(store: &ResearchArtifactStore, root: &Value) -> Result<Vec<Value>, String> {
    let refs = root["row_pages"]
        .as_array()
        .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
    let count = root["sample_rows"]
        .as_u64()
        .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
    if refs.len() != 1 || !(1..=50).contains(&count) || root["total_rows"].as_u64() != Some(count) {
        return Err("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID".into());
    }
    let id = refs[0]
        .as_str()
        .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
    let rows: Vec<Value> = read_verified_result(store, id)?;
    if rows.len() != count as usize
        || rows.iter().any(|row| {
            row["decision_closed_ms"].as_u64().is_none()
                || ["primary_return", "secondary_return", "residual_return"]
                    .into_iter()
                    .any(|field| {
                        !row[field].is_null() && row[field].as_f64().is_none_or(|n| !n.is_finite())
                    })
                || (!row["unavailable_reason"].is_null()
                    && !matches!(
                        row["unavailable_reason"].as_str(),
                        Some(
                            "PAIR_RESIDUAL_FIRST_BAR"
                                | "PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE"
                                | "PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE"
                        )
                    ))
                || (!row["secondary_source_gap"].is_null()
                    && !matches!(
                        row["secondary_source_gap"].as_str(),
                        Some(
                            "JOINT_NO_COMPLETED_SOURCE_BAR"
                                | "JOINT_NO_EXACT_CLOSE"
                                | "JOINT_SOURCE_VALUE_MISSING"
                                | "JOINT_SOURCE_BAR_STALE"
                        )
                    ))
                || (row["residual_return"].is_null() != !row["unavailable_reason"].is_null())
                || (!row["residual_return"].is_null()
                    && (row["primary_return"].is_null()
                        || row["secondary_return"].is_null()
                        || !row["secondary_source_gap"].is_null()))
        })
    {
        return Err("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID".into());
    }
    Ok(rows)
}

pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    result_id: &str,
    expires_at_ms: Option<u64>,
    root: &Value,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    let (primary, secondary) = checked_root(root)?;
    match view {
        ResearchResultView::Summary => {
            let rows = bounded_sample(store, root)?;
            Ok(json!({
                "view":"summary",
                "schema":PAIR_RESIDUAL_RESULT_SCHEMA,
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "summary":root["summary"],
                "model":root["model"],
                "join":"exact_closed",
                "primary":primary,
                "secondary":secondary,
                "quality":root["quality"],
                "rows":rows,
                "sample_scope":"first_50_decisions_only",
                "total_rows":root["sample_rows"],
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            let a = joint_result::checked_port(store, primary)?;
            let b = joint_result::checked_port(store, secondary)?;
            let sample = bounded_sample(store, root)?;
            Ok(json!({
                "view":"export",
                "schema":"okx.research.pair-return-residual-export/v1",
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "integrity":{
                    "quality":"immutable_sources_verified_publication_unverified",
                    "source_artifacts":[a,b],
                    "sample_rows_checksum_verified":true,
                    "sample_rows":sample.len(),
                    "semantic_reexecution_verified":false,
                    "historical_publication_verified":false,
                    "semantics":"descriptive_dimensionless_return_residual_no_trades_or_portfolio",
                },
                "summary":root["summary"],
                "model":root["model"],
                "join":"exact_closed",
                "side_effects":"none",
            }))
        }
        _ => Err("PAIR_RESIDUAL_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
