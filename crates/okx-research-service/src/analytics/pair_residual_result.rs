//! Explicit, bounded presentation of versioned descriptive return models.
//! Neither source SHA nor a sample checksum proves complete semantic replay.
use super::{
    pair_residual::{PAIR_RESIDUAL_RESULT_SCHEMA, PAIR_RESIDUAL_TRAIN_RESULT_SCHEMA},
    result::read_verified_result,
    result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::ResearchResultView;
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultVersion {
    FixedBetaV1,
    TrainPrefixV2,
}

impl ResultVersion {
    const fn sample_scope(self) -> &'static str {
        match self {
            Self::FixedBetaV1 => "first_50_decisions_only",
            Self::TrainPrefixV2 => "holdout_head_25_tail_25",
        }
    }

    const fn export_schema(self) -> &'static str {
        match self {
            Self::FixedBetaV1 => "okx.research.pair-return-residual-export/v1",
            Self::TrainPrefixV2 => "okx.research.pair-return-residual-export/v2",
        }
    }
}

fn checked_root(root: &Value) -> Result<(ResultVersion, &Value, &Value), String> {
    if root["kind"] != "pair_return_residual"
        || root["data_mode"] != "counterfactual"
        || root["join"] != "exact_closed"
        || root["publication_time_verified"] != false
        || root["semantic_reexecution_verified"] != false
        || root["summary"]["primary_return_unit"] != "ratio"
        || root["summary"]["secondary_return_unit"] != "ratio"
        || root["summary"]["residual_unit"] != "ratio"
        || root["summary"]["beta_unit"] != "coefficient"
        || !root["summary"]["strategy_signal"].is_null()
        || !root["summary"]["position_model"].is_null()
        || !root["summary"]["trade_count"].is_null()
        || !root["summary"]["portfolio_pnl"].is_null()
    {
        return Err("PAIR_RESIDUAL_RESULT_MANIFEST_INVALID".into());
    }
    let version = if root["schema"] == PAIR_RESIDUAL_RESULT_SCHEMA
        && root["model"]["kind"] == "fixed_return_beta"
        && root["sample_scope"] == "first_50_decisions_only"
        && root["model"]["beta"]
            .as_f64()
            .is_some_and(|n| n.is_finite() && n.abs() <= 1_000.0)
        && root["summary"]["semantics"]
            == "descriptive_fixed_beta_return_residual_no_positions_or_trades"
        && root["summary"]["beta"] == root["model"]["beta"]
        && root["summary"]["beta_origin"] == "caller_assumption_unverified"
    {
        ResultVersion::FixedBetaV1
    } else if root["schema"] == PAIR_RESIDUAL_TRAIN_RESULT_SCHEMA
        && root["code_version"] == "pair-residual/2.frozen-train-prefix-return-ols"
        && root["model"]["kind"] == "train_prefix_return_ols_v1"
        && root["model"]["train_fraction_bps"]
            .as_u64()
            .is_some_and(|value| (5_000..=9_000).contains(&value))
        && root["sample_scope"] == "holdout_head_25_tail_25"
        && root["summary"]["semantics"]
            == "descriptive_train_prefix_return_ols_holdout_residual_no_positions_or_trades"
        && root["summary"]["beta_origin"] == "causally_fitted_train_prefix_only"
        && root["summary"]["train_fraction_bps"] == root["model"]["train_fraction_bps"]
        && root["summary"]["alpha_unit"] == "ratio"
        && root["summary"]["split_index"].as_u64().is_some()
        && root["summary"]["split_closed_ms"].as_u64().is_some()
        && root["summary"]["train_valid_pairs"].as_u64().is_some()
        && root["summary"]["holdout_paired_returns"].as_u64().is_some()
        && root["summary"]["holdout_unavailable_returns"]
            .as_u64()
            .is_some()
        && root["summary"]["holdout_decisions"] == root["holdout_rows"]
        && root["holdout_rows"].as_u64().is_some_and(|n| n > 0)
        && (root["summary"]["fit_issue"].is_null()
            || matches!(
                root["summary"]["fit_issue"].as_str(),
                Some("PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS")
                    | Some("PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE")
            ))
        && (match root["summary"]["fit_issue"].as_str() {
            None => {
                ["fitted_alpha", "fitted_beta"].into_iter().all(|key| {
                    root["summary"][key]
                        .as_f64()
                        .is_some_and(|value| value.is_finite())
                }) && root["summary"]["fitted_beta"]
                    .as_f64()
                    .is_some_and(|beta| beta.abs() <= 1_000.0)
                    && root["summary"]["fit_status"] == "fitted"
            }
            Some(_) => {
                root["summary"]["fitted_alpha"].is_null()
                    && root["summary"]["fitted_beta"].is_null()
                    && root["summary"]["fit_status"] == "unavailable"
                    && root["summary"]["holdout_paired_returns"] == 0
            }
        })
    {
        ResultVersion::TrainPrefixV2
    } else {
        return Err("PAIR_RESIDUAL_RESULT_MANIFEST_INVALID".into());
    };
    Ok((version, &root["primary"], &root["secondary"]))
}

fn bounded_sample(
    store: &ResearchArtifactStore,
    root: &Value,
    version: ResultVersion,
) -> Result<Vec<Value>, String> {
    let refs = root["row_pages"]
        .as_array()
        .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
    let count = root["sample_rows"]
        .as_u64()
        .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
    if refs.len() != 1 || !(1..=50).contains(&count) || root["total_rows"].as_u64() != Some(count) {
        return Err("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID".into());
    }
    if version == ResultVersion::TrainPrefixV2
        && root["holdout_rows"].as_u64().map(|n| n.min(50)) != Some(count)
    {
        return Err("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID".into());
    }
    let id = refs[0]
        .as_str()
        .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
    let rows: Vec<Value> = read_verified_result(store, id)?;
    if rows.len() != count as usize
        || rows.iter().any(|row| {
            row["decision_closed_ms"].as_u64().is_none()
                || (version == ResultVersion::TrainPrefixV2
                    && (row["source_index"].as_u64().is_none()
                        || row["source_index"].as_u64() < root["summary"]["split_index"].as_u64()
                        || row["source_index"].as_u64()
                            >= root["summary"]["total_decisions"].as_u64()
                        || row["segment"] != "holdout"))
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
                    )
                    && !(version == ResultVersion::TrainPrefixV2
                        && matches!(
                            row["unavailable_reason"].as_str(),
                            Some("PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS")
                                | Some("PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE")
                        )))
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
        || (version == ResultVersion::TrainPrefixV2
            && rows.windows(2).any(|pair| {
                pair[0]["source_index"].as_u64() >= pair[1]["source_index"].as_u64()
                    || pair[0]["decision_closed_ms"].as_u64()
                        >= pair[1]["decision_closed_ms"].as_u64()
            }))
    {
        return Err("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID".into());
    }
    if version == ResultVersion::TrainPrefixV2 {
        let split = root["summary"]["split_index"]
            .as_u64()
            .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
        let holdout_count = root["holdout_rows"]
            .as_u64()
            .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
        let first_ms = root["primary"]["start_ms"]
            .as_u64()
            .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
        let interval = root["primary"]["timeframe_ms"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
        for (index, row) in rows.iter().enumerate() {
            let index = index as u64;
            let holdout_offset = if holdout_count <= 50 || index < 25 {
                index
            } else {
                holdout_count - 50 + index
            };
            let expected_index = split
                .checked_add(holdout_offset)
                .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
            let expected_close = expected_index
                .checked_add(1)
                .and_then(|n| n.checked_mul(interval))
                .and_then(|n| n.checked_add(first_ms))
                .ok_or("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID")?;
            if row["source_index"].as_u64() != Some(expected_index)
                || row["decision_closed_ms"].as_u64() != Some(expected_close)
            {
                return Err("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID".into());
            }
        }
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
    let (version, primary, secondary) = checked_root(root)?;
    match view {
        ResearchResultView::Summary => {
            let rows = bounded_sample(store, root, version)?;
            Ok(json!({
                "view":"summary",
                "schema":root["schema"],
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
                "sample_scope":version.sample_scope(),
                "total_rows":root["sample_rows"],
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            let a = result_integrity::checked_port(store, primary)?;
            let b = result_integrity::checked_port(store, secondary)?;
            let sample = bounded_sample(store, root, version)?;
            Ok(json!({
                "view":"export",
                "schema":version.export_schema(),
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
