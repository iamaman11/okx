//! Explicit, bounded presentation of versioned descriptive return models.
//! Neither source SHA nor a sample checksum proves complete semantic replay.
use super::{
    pair_residual::{
        PAIR_RESIDUAL_APPLICABILITY_RESULT_SCHEMA, PAIR_RESIDUAL_RESULT_SCHEMA,
        PAIR_RESIDUAL_TRAIN_RESULT_SCHEMA,
    },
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
    ApplicabilityV3,
}

impl ResultVersion {
    const fn is_train_prefix(self) -> bool {
        matches!(self, Self::TrainPrefixV2 | Self::ApplicabilityV3)
    }

    const fn sample_scope(self) -> &'static str {
        match self {
            Self::FixedBetaV1 => "first_50_decisions_only",
            Self::TrainPrefixV2 | Self::ApplicabilityV3 => "holdout_head_25_tail_25",
        }
    }

    const fn export_schema(self) -> &'static str {
        match self {
            Self::FixedBetaV1 => "okx.research.pair-return-residual-export/v1",
            Self::TrainPrefixV2 => "okx.research.pair-return-residual-export/v2",
            Self::ApplicabilityV3 => "okx.research.pair-return-residual-export/v3",
        }
    }
}

/// Keep new evidence opt-in and preserve the old v2 manifest contract. This
/// only verifies bounded shape and internal consistency, not full numeric
/// replay (which is expressly false in every result's integrity statement).
fn checked_applicability(root: &Value) -> bool {
    let a = &root["summary"]["applicability"];
    let Some(fields) = a.as_object() else {
        return false;
    };
    const KEYS: [&str; 10] = [
        "train_r_squared",
        "train_mean_primary_return",
        "holdout_baseline_rms",
        "holdout_model_rms",
        "holdout_r_squared_vs_train_mean",
        "holdout_scored_pairs",
        "holdout_status",
        "stationarity",
        "price_cointegration",
        "trading_profitability",
    ];
    if fields.len() != KEYS.len() || !KEYS.into_iter().all(|key| fields.contains_key(key)) {
        return false;
    }
    let finite_or_null =
        |key: &str| a[key].is_null() || a[key].as_f64().is_some_and(f64::is_finite);
    if a["stationarity"] != "not_tested"
        || a["price_cointegration"] != "not_applicable_to_return_ols"
        || a["trading_profitability"] != "not_tested"
        || ![
            "train_r_squared",
            "train_mean_primary_return",
            "holdout_baseline_rms",
            "holdout_model_rms",
            "holdout_r_squared_vs_train_mean",
        ]
        .into_iter()
        .all(finite_or_null)
    {
        return false;
    }
    let Some(scored) = a["holdout_scored_pairs"].as_u64() else {
        return false;
    };
    if root["summary"]["holdout_paired_returns"].as_u64() != Some(scored) {
        return false;
    }
    let available_fit = root["summary"]["fit_issue"].is_null();
    if !available_fit
        && (!a["train_mean_primary_return"].is_null() || !a["train_r_squared"].is_null())
    {
        return false;
    }
    if available_fit
        != a["train_mean_primary_return"]
            .as_f64()
            .is_some_and(f64::is_finite)
    {
        return false;
    }
    if a["train_r_squared"]
        .as_f64()
        .is_some_and(|score| !(0.0..=1.0 + 1e-9).contains(&score))
    {
        return false;
    }
    if scored == 0 {
        if !a["holdout_baseline_rms"].is_null() || !a["holdout_model_rms"].is_null() {
            return false;
        }
    } else if !["holdout_baseline_rms", "holdout_model_rms"]
        .into_iter()
        .all(|key| a[key].as_f64().is_some_and(|v| v.is_finite() && v >= 0.0))
    {
        return false;
    }
    match a["holdout_status"].as_str() {
        Some("available") => {
            let baseline = a["holdout_baseline_rms"].as_f64().unwrap_or(0.0);
            let model = a["holdout_model_rms"].as_f64().unwrap_or(0.0);
            let observed = a["holdout_r_squared_vs_train_mean"].as_f64();
            let expected = 1.0 - (model / baseline).powi(2);
            available_fit
                && scored >= 30
                && baseline > 1e-12
                && observed.is_some_and(|score| {
                    score.is_finite()
                        && score <= 1.0 + 1e-9
                        && expected.is_finite()
                        && (score - expected).abs() <= 1e-8 * (1.0 + expected.abs())
                })
        }
        Some("insufficient_holdout_pairs") => {
            available_fit && scored < 30 && a["holdout_r_squared_vs_train_mean"].is_null()
        }
        Some("degenerate_baseline") => {
            available_fit
                && scored >= 30
                && a["holdout_baseline_rms"]
                    .as_f64()
                    .is_some_and(|rms| rms <= 1e-12)
                && a["holdout_r_squared_vs_train_mean"].is_null()
        }
        Some("model_unavailable") => {
            !available_fit && scored == 0 && a["holdout_r_squared_vs_train_mean"].is_null()
        }
        _ => false,
    }
}

fn checked_train_version(root: &Value) -> Option<ResultVersion> {
    if root["schema"] == PAIR_RESIDUAL_TRAIN_RESULT_SCHEMA
        && root["code_version"] == "pair-residual/2.frozen-train-prefix-return-ols"
        && root["model"]["kind"] == "train_prefix_return_ols_v1"
        && root["summary"]["semantics"]
            == "descriptive_train_prefix_return_ols_holdout_residual_no_positions_or_trades"
        && root["summary"]["applicability"].is_null()
    {
        Some(ResultVersion::TrainPrefixV2)
    } else if root["schema"] == PAIR_RESIDUAL_APPLICABILITY_RESULT_SCHEMA
        && root["code_version"] == "pair-residual/3.train-prefix-oos-applicability"
        && root["model"]["kind"] == "train_prefix_return_ols_diagnostics_v1"
        && root["summary"]["semantics"]
            == "descriptive_train_prefix_return_ols_oos_applicability_no_signals_or_trades"
        && checked_applicability(root)
    {
        Some(ResultVersion::ApplicabilityV3)
    } else {
        None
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
    } else if let Some(train_version) = checked_train_version(root)
        && root["model"]["train_fraction_bps"]
            .as_u64()
            .is_some_and(|value| (5_000..=9_000).contains(&value))
        && root["sample_scope"] == "holdout_head_25_tail_25"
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
        train_version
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
    if version.is_train_prefix() && root["holdout_rows"].as_u64().map(|n| n.min(50)) != Some(count)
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
                || (version.is_train_prefix()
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
                    && !(version.is_train_prefix()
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
        || (version.is_train_prefix()
            && rows.windows(2).any(|pair| {
                pair[0]["source_index"].as_u64() >= pair[1]["source_index"].as_u64()
                    || pair[0]["decision_closed_ms"].as_u64()
                        >= pair[1]["decision_closed_ms"].as_u64()
            }))
    {
        return Err("PAIR_RESIDUAL_RESULT_SAMPLE_INVALID".into());
    }
    if version.is_train_prefix() {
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
