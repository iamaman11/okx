//! Strict, bounded projection of immutable expanding return-OLS evidence.
//! The checks below verify shape, declared arithmetic and sample identity,
//! not independent replay of every unobserved holdout return.
use super::{
    pair_walk_forward::{CODE_VERSION, EXPORT_SCHEMA, RESULT_SCHEMA},
    result::read_verified_result,
    result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::{PairResidualModel, ResearchResultView};
use okx_strategy_core::pair_models::MIN_HOLDOUT_APPLICABILITY_PAIRS;
use serde_json::{Value, json};

const INVALID: &str = "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID";
const BAD_SAMPLE: &str = "PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID";

fn finite_or_null(value: &Value) -> bool {
    value.is_null() || value.as_f64().is_some_and(f64::is_finite)
}

fn finite_positive_or_null(value: &Value) -> bool {
    value.is_null() || value.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)
}

fn exactly_optional_finite(value: &Value, expected: Option<f64>) -> bool {
    match expected {
        Some(number) => number.is_finite() && value.as_f64() == Some(number),
        None => value.is_null(),
    }
}

fn checked_applicability(fold: &Value, fit_available: bool) -> bool {
    let a = &fold["applicability"];
    let Some(fields) = a.as_object() else {
        return false;
    };
    const KEYS: [&str; 7] = [
        "train_r_squared",
        "train_mean_primary_return",
        "holdout_baseline_rms",
        "holdout_model_rms",
        "holdout_r_squared_vs_train_mean",
        "holdout_scored_pairs",
        "holdout_status",
    ];
    if fields.len() != KEYS.len() || !KEYS.into_iter().all(|key| fields.contains_key(key)) {
        return false;
    }
    if ![
        "train_r_squared",
        "train_mean_primary_return",
        "holdout_r_squared_vs_train_mean",
    ]
    .into_iter()
    .all(|key| finite_or_null(&a[key]))
        || !["holdout_baseline_rms", "holdout_model_rms"]
            .into_iter()
            .all(|key| finite_positive_or_null(&a[key]))
    {
        return false;
    }
    let Some(scored) = a["holdout_scored_pairs"].as_u64() else {
        return false;
    };
    if fold["holdout_paired_returns"].as_u64() != Some(scored)
        || fold["rms_residual"] != a["holdout_model_rms"]
        || (fit_available
            != a["train_mean_primary_return"]
                .as_f64()
                .is_some_and(f64::is_finite))
        || (!fit_available && !a["train_r_squared"].is_null())
        || a["train_r_squared"]
            .as_f64()
            .is_some_and(|n| !(0.0..=1.0 + 1e-9).contains(&n))
    {
        return false;
    }
    if scored == 0 {
        if !a["holdout_baseline_rms"].is_null() || !a["holdout_model_rms"].is_null() {
            return false;
        }
    } else if !["holdout_baseline_rms", "holdout_model_rms"]
        .into_iter()
        .all(|key| a[key].as_f64().is_some_and(|n| n.is_finite() && n >= 0.0))
    {
        return false;
    }
    match a["holdout_status"].as_str() {
        Some("available") => {
            let baseline = a["holdout_baseline_rms"].as_f64().unwrap_or(0.0);
            let model = a["holdout_model_rms"].as_f64().unwrap_or(0.0);
            let expected = 1.0 - (model / baseline).powi(2);
            fit_available
                && scored >= MIN_HOLDOUT_APPLICABILITY_PAIRS as u64
                && baseline > 1e-12
                && a["holdout_r_squared_vs_train_mean"]
                    .as_f64()
                    .is_some_and(|actual| {
                        actual.is_finite()
                            && actual <= 1.0 + 1e-9
                            && expected.is_finite()
                            && (actual - expected).abs() <= 1e-8 * (1.0 + expected.abs())
                    })
        }
        Some("insufficient_holdout_pairs") => {
            fit_available
                && scored < MIN_HOLDOUT_APPLICABILITY_PAIRS as u64
                && a["holdout_r_squared_vs_train_mean"].is_null()
        }
        Some("degenerate_baseline") => {
            fit_available
                && scored >= MIN_HOLDOUT_APPLICABILITY_PAIRS as u64
                && a["holdout_baseline_rms"]
                    .as_f64()
                    .is_some_and(|n| n <= 1e-12)
                && a["holdout_r_squared_vs_train_mean"].is_null()
        }
        Some("model_unavailable") => {
            !fit_available && scored == 0 && a["holdout_r_squared_vs_train_mean"].is_null()
        }
        _ => false,
    }
}

fn checked_root(root: &Value) -> Result<(&Value, &Value, &Vec<Value>), String> {
    if root["kind"] != "pair_return_walk_forward"
        || root["schema"] != RESULT_SCHEMA
        || root["code_version"] != CODE_VERSION
        || root["data_mode"] != "counterfactual"
        || root["join"] != "exact_closed"
        || root["source_proof"] != "immutable_sha256_verified_not_publication_time"
        || root["publication_time_verified"] != false
        || root["semantic_reexecution_verified"] != false
        || root["side_effects"] != "none"
        || root["sample_scope"] != "per_fold_head4_tail4"
        || root["model"]["kind"] != "expanding_walk_forward_return_ols_v1"
    {
        return Err(INVALID.into());
    }
    let model = &root["model"];
    let bps = model["train_fraction_bps"]
        .as_u64()
        .filter(|n| {
            (u64::from(PairResidualModel::MIN_TRAIN_FRACTION_BPS)
                ..=u64::from(PairResidualModel::MAX_TRAIN_FRACTION_BPS))
                .contains(n)
        })
        .ok_or(INVALID)?;
    let folds = model["folds"]
        .as_u64()
        .filter(|n| {
            (u64::from(PairResidualModel::MIN_WALK_FORWARD_FOLDS)
                ..=u64::from(PairResidualModel::MAX_WALK_FORWARD_FOLDS))
                .contains(n)
        })
        .ok_or(INVALID)?;
    let summary = &root["summary"];
    if !summary.as_object().is_some_and(|fields| {
        [
            "min_oos_r_squared",
            "max_oos_r_squared",
            "oos_r_squared_spread",
        ]
        .into_iter()
        .all(|key| fields.contains_key(key))
    }) || summary["semantics"]
        != "contemporaneous_return_explanation_expanding_walk_forward_no_forecast_or_trades"
        || summary["availability_proven"] != false
        || summary["forecast_verified"] != false
        || summary["stationarity"] != "not_tested"
        || summary["price_cointegration"] != "not_applicable_to_return_ols"
        || summary["trading_profitability"] != "not_tested"
        || summary["strategy_signal"] != Value::Null
        || summary["position_model"] != Value::Null
        || summary["trade_count"] != Value::Null
        || summary["portfolio_pnl"] != Value::Null
        || summary["train_fraction_bps"] != model["train_fraction_bps"]
        || summary["fold_count"] != model["folds"]
        || summary["quality"] != root["quality"]
        || summary["primary_return_unit"] != "ratio"
        || summary["secondary_return_unit"] != "ratio"
        || summary["residual_unit"] != "ratio"
        || summary["alpha_unit"] != "ratio"
        || summary["beta_unit"] != "coefficient"
    {
        return Err(INVALID.into());
    }
    let first = &root["primary"];
    let second = &root["secondary"];
    let first_ms = first["start_ms"].as_u64().ok_or(INVALID)?;
    let end_ms = first["end_ms"].as_u64().ok_or(INVALID)?;
    let timeframe = first["timeframe_ms"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(INVALID)?;
    let total = end_ms
        .checked_sub(first_ms)
        .filter(|n| *n > 0 && *n % timeframe == 0)
        .ok_or(INVALID)?
        / timeframe;
    if second["timeframe_ms"] != first["timeframe_ms"]
        || summary["total_decisions"].as_u64() != Some(total)
        || summary["total_bars"].as_u64() != Some(total)
    {
        return Err(INVALID.into());
    }
    let split = total.checked_mul(bps).map(|n| n / 10_000).ok_or(INVALID)?;
    let remaining = total.checked_sub(split).ok_or(INVALID)?;
    if split <= PairResidualModel::MIN_TRAIN_PAIRS
        || remaining < PairResidualModel::MIN_WALK_FORWARD_HOLDOUT_BARS * folds
        || summary["initial_split_index"].as_u64() != Some(split)
    {
        return Err(INVALID.into());
    }
    let rows = root["folds"].as_array().ok_or(INVALID)?;
    if rows.len() != folds as usize {
        return Err(INVALID.into());
    }
    let mut available = 0u64;
    let mut negative = 0u64;
    let mut min_skill: Option<f64> = None;
    let mut max_skill: Option<f64> = None;
    let mut scored_sum = 0u64;
    let mut unavailable_sum = 0u64;
    let mut previous_train_valid_pairs = 0u64;
    for (index, fold) in rows.iter().enumerate() {
        let i = index as u64;
        let start = split + remaining.checked_mul(i).ok_or(INVALID)? / folds;
        let end = split + remaining.checked_mul(i + 1).ok_or(INVALID)? / folds;
        let paired = fold["holdout_paired_returns"].as_u64().ok_or(INVALID)?;
        let missing = fold["holdout_unavailable_returns"]
            .as_u64()
            .ok_or(INVALID)?;
        if fold["fold_index"].as_u64() != Some(i)
            || fold["train_end_index"].as_u64() != Some(start)
            || fold["holdout_start_index"].as_u64() != Some(start)
            || fold["holdout_end_index"].as_u64() != Some(end)
            || fold["train_valid_pairs"].as_u64().is_none()
            || fold["train_valid_pairs"].as_u64() >= Some(start)
            || paired.checked_add(missing) != Some(end - start)
            || fold["sample_rows"].as_u64() != Some(8)
            || !["mean_residual", "rms_residual", "max_abs_residual"]
                .into_iter()
                .all(|key| finite_or_null(&fold[key]))
            || !finite_positive_or_null(&fold["rms_residual"])
            || !finite_positive_or_null(&fold["max_abs_residual"])
        {
            return Err(INVALID.into());
        }
        let fit_issue = fold["fit_issue"].as_str();
        let fit_available = fit_issue.is_none();
        let train_valid_pairs = fold["train_valid_pairs"].as_u64().ok_or(INVALID)?;
        if (!fold["fit_issue"].is_null() && fit_issue.is_none())
            || train_valid_pairs < previous_train_valid_pairs
            || fit_issue.is_some_and(|code| {
                !matches!(
                    code,
                    "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS"
                        | "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE"
                )
            })
            || (fit_available
                && (fold["fit_status"] != "fitted"
                    || !["fitted_alpha", "fitted_beta"]
                        .into_iter()
                        .all(|key| fold[key].as_f64().is_some_and(f64::is_finite))
                    || fold["fitted_beta"]
                        .as_f64()
                        .is_some_and(|n| n.abs() > PairResidualModel::MAX_ABS_BETA)))
            || (!fit_available
                && (fold["fit_status"] != "unavailable"
                    || !fold["fitted_alpha"].is_null()
                    || !fold["fitted_beta"].is_null()
                    || paired != 0))
            || (fit_available && train_valid_pairs < PairResidualModel::MIN_TRAIN_PAIRS)
            || (fit_issue == Some("PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS")
                && train_valid_pairs >= PairResidualModel::MIN_TRAIN_PAIRS)
            || (fit_issue == Some("PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE")
                && train_valid_pairs < PairResidualModel::MIN_TRAIN_PAIRS)
            || (paired == 0
                && !["mean_residual", "rms_residual", "max_abs_residual"]
                    .into_iter()
                    .all(|key| fold[key].is_null()))
            || (paired > 0
                && !["mean_residual", "rms_residual", "max_abs_residual"]
                    .into_iter()
                    .all(|key| fold[key].as_f64().is_some_and(f64::is_finite)))
            || !checked_applicability(fold, fit_available)
        {
            return Err(INVALID.into());
        }
        previous_train_valid_pairs = train_valid_pairs;
        scored_sum = scored_sum.checked_add(paired).ok_or(INVALID)?;
        unavailable_sum = unavailable_sum.checked_add(missing).ok_or(INVALID)?;
        if let Some(score) = fold["applicability"]["holdout_r_squared_vs_train_mean"].as_f64() {
            available += 1;
            negative += u64::from(score < 0.0);
            min_skill = Some(min_skill.map_or(score, |previous| previous.min(score)));
            max_skill = Some(max_skill.map_or(score, |previous| previous.max(score)));
        }
    }
    if summary["holdout_paired_returns"].as_u64() != Some(scored_sum)
        || summary["holdout_unavailable_returns"].as_u64() != Some(unavailable_sum)
        || scored_sum.checked_add(unavailable_sum) != Some(remaining)
        || summary["available_folds"].as_u64() != Some(available)
        || summary["negative_skill_folds"].as_u64() != Some(negative)
        || !exactly_optional_finite(&summary["min_oos_r_squared"], min_skill)
        || !exactly_optional_finite(&summary["max_oos_r_squared"], max_skill)
    {
        return Err(INVALID.into());
    }
    let expected_spread = match (min_skill, max_skill) {
        (Some(minimum), Some(maximum)) if available >= 2 => Some(maximum - minimum),
        _ => None,
    };
    if !exactly_optional_finite(&summary["oos_r_squared_spread"], expected_spread) {
        return Err(INVALID.into());
    }
    Ok((first, second, rows))
}

fn checked_sample(
    store: &ResearchArtifactStore,
    root: &Value,
    folds: &[Value],
) -> Result<Vec<Value>, String> {
    let refs = root["row_pages"].as_array().ok_or(BAD_SAMPLE)?;
    let count = root["sample_rows"].as_u64().ok_or(BAD_SAMPLE)?;
    if refs.len() != 1
        || count != folds.len() as u64 * 8
        || root["total_rows"].as_u64() != Some(count)
    {
        return Err(BAD_SAMPLE.into());
    }
    let id = refs[0].as_str().ok_or(BAD_SAMPLE)?;
    let rows: Vec<Value> = read_verified_result(store, id)?;
    if rows.len() != count as usize {
        return Err(BAD_SAMPLE.into());
    }
    let first_ms = root["primary"]["start_ms"].as_u64().ok_or(BAD_SAMPLE)?;
    let timeframe = root["primary"]["timeframe_ms"].as_u64().ok_or(BAD_SAMPLE)?;
    for (index, row) in rows.iter().enumerate() {
        let fold_index = index / 8;
        let local_index = (index % 8) as u64;
        let fold = &folds[fold_index];
        let start = fold["holdout_start_index"].as_u64().ok_or(BAD_SAMPLE)?;
        let end = fold["holdout_end_index"].as_u64().ok_or(BAD_SAMPLE)?;
        let expected_source = if local_index < 4 {
            start.checked_add(local_index)
        } else {
            end.checked_sub(8 - local_index)
        }
        .ok_or(BAD_SAMPLE)?;
        let expected_close = expected_source
            .checked_add(1)
            .and_then(|n| n.checked_mul(timeframe))
            .and_then(|n| n.checked_add(first_ms))
            .ok_or(BAD_SAMPLE)?;
        let expected_fields = [
            "fold_index",
            "source_index",
            "segment",
            "decision_closed_ms",
            "primary_return",
            "secondary_return",
            "residual_return",
            "unavailable_reason",
            "secondary_source_gap",
        ];
        if !row.as_object().is_some_and(|fields| {
            fields.len() == expected_fields.len()
                && expected_fields
                    .into_iter()
                    .all(|key| fields.contains_key(key))
        }) || row["fold_index"].as_u64() != Some(fold_index as u64)
            || row["source_index"].as_u64() != Some(expected_source)
            || row["decision_closed_ms"].as_u64() != Some(expected_close)
            || row["segment"] != "holdout"
            || ["primary_return", "secondary_return", "residual_return"]
                .into_iter()
                .any(|key| !finite_or_null(&row[key]))
            || (!row["unavailable_reason"].is_null()
                && !matches!(
                    row["unavailable_reason"].as_str(),
                    Some(
                        "PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE"
                            | "PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE"
                            | "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS"
                            | "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE"
                    )
                ))
            || (matches!(
                row["unavailable_reason"].as_str(),
                Some(
                    "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS"
                        | "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE"
                )
            ) && row["unavailable_reason"] != fold["fit_issue"])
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
            || (matches!(
                row["unavailable_reason"].as_str(),
                Some(
                    "PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE"
                        | "PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE"
                )
            ) != !row["secondary_source_gap"].is_null())
            || (row["residual_return"].is_null() == row["unavailable_reason"].is_null())
            || (!row["residual_return"].is_null()
                && (row["primary_return"].is_null()
                    || row["secondary_return"].is_null()
                    || !row["secondary_source_gap"].is_null()))
        {
            return Err(BAD_SAMPLE.into());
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
    let (primary, secondary, folds) = checked_root(root)?;
    match view {
        ResearchResultView::Summary => {
            let rows = checked_sample(store, root, folds)?;
            Ok(json!({
                "view":"summary",
                "schema":root["schema"],
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "summary":root["summary"],
                "model":root["model"],
                "folds":folds,
                "join":"exact_closed",
                "primary":primary,
                "secondary":secondary,
                "quality":root["quality"],
                "rows":rows,
                "sample_scope":"per_fold_head4_tail4",
                "total_rows":root["sample_rows"],
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            let first = result_integrity::checked_port(store, primary)?;
            let second = result_integrity::checked_port(store, secondary)?;
            let rows = checked_sample(store, root, folds)?;
            Ok(json!({
                "view":"export",
                "schema":EXPORT_SCHEMA,
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "integrity":{
                    "quality":"immutable_sources_verified_publication_unverified",
                    "source_artifacts":[first,second],
                    "sample_rows_checksum_verified":true,
                    "sample_rows":rows.len(),
                    "semantic_reexecution_verified":false,
                    "historical_publication_verified":false,
                    "semantics":"contemporaneous_return_explanation_no_trades_or_portfolio",
                },
                "summary":root["summary"],
                "folds":folds,
                "model":root["model"],
                "join":"exact_closed",
                "side_effects":"none",
            }))
        }
        _ => Err("PAIR_WALK_FORWARD_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
