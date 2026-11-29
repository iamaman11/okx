//! Bounded immutable lagged-return OLS readback and negative tamper checks.
//! A sampled checksum is not semantic replay of all aggregate statistics.
use super::{cursor, pair_lagged, result::read_verified_result, result_integrity};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::ResearchResultView;
use serde_json::{Value, json};

const INVALID: &str = "PAIR_LAGGED_RESULT_MANIFEST_INVALID";
const BAD_SAMPLE: &str = "PAIR_LAGGED_RESULT_SAMPLE_INVALID";
// Leave ample room for the Edge request/quality envelope (12_288 bytes).
const SUMMARY_PAGE_BYTES: usize = 9_000;

pub(super) struct Page<'a> {
    pub root_id: &'a str,
    pub cursor: Option<&'a cursor::Cursor>,
    pub limit: u16,
    pub signing_key: &'a [u8],
}

fn finite_or_null(value: &Value) -> bool {
    value.is_null() || value.as_f64().is_some_and(f64::is_finite)
}

// JSON null and a string are the only legal optional reason encodings.
// `Value::as_str()` alone conflates JSON numbers/objects with a missing reason.
fn strict_optional_reason(value: &Value) -> Option<Option<&str>> {
    match value {
        Value::Null => Some(None),
        Value::String(reason) => Some(Some(reason.as_str())),
        _ => None,
    }
}

fn exact_sample_keys(row: &Value) -> bool {
    const FIELDS: [&str; 9] = [
        "source_index",
        "segment",
        "decision_closed_ms",
        "predictor_closed_ms",
        "primary_return",
        "lagged_secondary_return",
        "residual_return",
        "unavailable_reason",
        "secondary_source_gap",
    ];
    row.as_object().is_some_and(|fields| {
        fields.len() == FIELDS.len() && FIELDS.into_iter().all(|key| fields.contains_key(key))
    })
}

fn checked_root(root: &Value) -> Result<(&Value, &Value), String> {
    if root["kind"] != "pair_return_lagged_ols"
        || root["schema"] != pair_lagged::RESULT_SCHEMA
        || root["code_version"] != pair_lagged::CODE_VERSION
        || root["quality"] != "counterfactual_close_order_only_publication_time_unverified"
        || root["data_mode"] != "counterfactual"
        || root["join"] != "exact_closed"
        || root["source_proof"] != "immutable_sha256_verified_not_publication_time"
        || root["publication_time_verified"] != false
        || root["semantic_reexecution_verified"] != false
        || root["side_effects"] != "none"
        || root["sample_scope"] != "holdout_head_25_tail_25_lagged_predictor"
        || root["model"]["kind"] != "lagged_return_ols_v1"
        || root["summary"]["semantics"]
            != "one_prior_closed_bar_return_ols_oos_no_live_publication_proof_or_trades"
        || root["summary"]["availability_basis"]
            != "closed_bar_order_assumption_not_venue_publication_time"
        || root["summary"]["forecast_structure_causal"] != true
        || root["summary"]["historical_publication_verified"] != false
        || root["summary"]["live_forecast_verified"] != false
        || root["summary"]["stationarity"] != "not_tested"
        || root["summary"]["price_cointegration"] != "not_applicable_to_return_ols"
        || root["summary"]["trading_profitability"] != "not_tested"
        || root["summary"]["predictor_lag_bars"] != 1
        || root["summary"]["train_fraction_bps"] != root["model"]["train_fraction_bps"]
        || root["summary"]["primary_return_unit"] != "ratio"
        || root["summary"]["lagged_secondary_return_unit"] != "ratio"
        || root["summary"]["residual_unit"] != "ratio"
        || root["summary"]["alpha_unit"] != "ratio"
        || root["summary"]["beta_unit"] != "coefficient"
        || !root["summary"]["strategy_signal"].is_null()
        || !root["summary"]["position_model"].is_null()
        || !root["summary"]["trade_count"].is_null()
        || !root["summary"]["portfolio_pnl"].is_null()
    {
        return Err(INVALID.into());
    }
    let bps = root["model"]["train_fraction_bps"]
        .as_u64()
        .filter(|n| (5_000..=9_000).contains(n))
        .ok_or(INVALID)?;
    let primary = &root["primary"];
    let secondary = &root["secondary"];
    let start = primary["start_ms"].as_u64().ok_or(INVALID)?;
    let end = primary["end_ms"].as_u64().ok_or(INVALID)?;
    let timeframe = primary["timeframe_ms"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(INVALID)?;
    let n = end
        .checked_sub(start)
        .filter(|span| *span > 0 && *span % timeframe == 0)
        .ok_or(INVALID)?
        / timeframe;
    let split = n.checked_mul(bps).map(|n| n / 10_000).ok_or(INVALID)?;
    let holdout = n.checked_sub(split).ok_or(INVALID)?;
    let s = &root["summary"];
    let predictor = &s["predictor_coverage"];
    let matched_predictors = predictor["matched_predictors"].as_u64().ok_or(INVALID)?;
    let unavailable_predictors = predictor["unavailable_predictors"]
        .as_u64()
        .ok_or(INVALID)?;
    let missing_target = predictor["first_unavailable_target_ms"].as_u64();
    // This proves only that a declared first-gap timestamp is on the native
    // eligible target grid, NOT that all unmaterialized rows were replayed.
    let eligible_start = start
        .checked_add(timeframe.checked_mul(3).ok_or(INVALID)?)
        .ok_or(INVALID)?;
    if predictor["total_target_bars"].as_u64() != Some(n)
        || predictor["warmup_bars"].as_u64() != Some(2)
        || matched_predictors
            .checked_add(unavailable_predictors)
            .and_then(|number| number.checked_add(2))
            != Some(n)
        || (!predictor["first_unavailable_target_ms"].is_null()
            && predictor["first_unavailable_target_ms"].as_u64().is_none())
        || ((unavailable_predictors == 0) != predictor["first_unavailable_target_ms"].is_null())
        || missing_target
            .is_some_and(|ms| ms < eligible_start || ms > end || (ms - start) % timeframe != 0)
    {
        return Err(INVALID.into());
    }
    if secondary["timeframe_ms"] != primary["timeframe_ms"]
        || split < 33
        || holdout < 30
        || s["total_decisions"].as_u64() != Some(n)
        || s["split_index"].as_u64() != Some(split)
        || s["holdout_decisions"].as_u64() != Some(holdout)
        || root["holdout_rows"].as_u64() != Some(holdout)
        || s["holdout_paired_returns"].as_u64().is_none()
        || s["holdout_unavailable_returns"].as_u64().is_none()
        || s["holdout_paired_returns"]
            .as_u64()
            .unwrap_or(0)
            .checked_add(s["holdout_unavailable_returns"].as_u64().unwrap_or(0))
            != Some(holdout)
        || s["raw_source_exact_closed_observations"]
            .as_u64()
            .is_none_or(|count| count > n)
        || s["train_valid_pairs"]
            .as_u64()
            .is_none_or(|count| count >= split)
        || s["split_closed_ms"].as_u64()
            != split
                .checked_mul(timeframe)
                .and_then(|ms| start.checked_add(ms))
        || ![
            "mean_residual",
            "rms_residual",
            "max_abs_residual",
            "fitted_alpha",
            "fitted_beta",
        ]
        .into_iter()
        .all(|key| finite_or_null(&s[key]))
    {
        return Err(INVALID.into());
    }
    match strict_optional_reason(&s["fit_issue"]).ok_or(INVALID)? {
        None => {
            if s["fit_status"] != "fitted"
                || !["fitted_alpha", "fitted_beta"]
                    .into_iter()
                    .all(|key| s[key].as_f64().is_some_and(f64::is_finite))
                || s["fitted_beta"]
                    .as_f64()
                    .is_none_or(|value| value.abs() > 1000.0)
            {
                return Err(INVALID.into());
            }
        }
        Some(
            "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS"
            | "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE",
        ) => {
            if s["fit_status"] != "unavailable"
                || !s["fitted_alpha"].is_null()
                || !s["fitted_beta"].is_null()
                || s["holdout_paired_returns"] != 0
            {
                return Err(INVALID.into());
            }
        }
        _ => return Err(INVALID.into()),
    }
    let a = &s["applicability"];
    if a.as_object().is_none()
        || a["holdout_scored_pairs"] != s["holdout_paired_returns"]
        || a["holdout_model_rms"] != s["rms_residual"]
        || ![
            "train_r_squared",
            "train_mean_primary_return",
            "holdout_baseline_rms",
            "holdout_model_rms",
            "holdout_r_squared_vs_train_mean",
        ]
        .into_iter()
        .all(|key| finite_or_null(&a[key]))
    {
        return Err(INVALID.into());
    }
    let scored = a["holdout_scored_pairs"].as_u64().ok_or(INVALID)?;
    match a["holdout_status"].as_str() {
        Some("available") => {
            let baseline = a["holdout_baseline_rms"].as_f64().ok_or(INVALID)?;
            let rms = a["holdout_model_rms"].as_f64().ok_or(INVALID)?;
            let score = a["holdout_r_squared_vs_train_mean"]
                .as_f64()
                .ok_or(INVALID)?;
            let expected = 1.0 - (rms / baseline).powi(2);
            if scored < 30
                || baseline <= 1e-12
                || !expected.is_finite()
                || (score - expected).abs() > 1e-8 * (1.0 + expected.abs())
            {
                return Err(INVALID.into());
            }
        }
        Some("insufficient_holdout_pairs")
            if scored < 30 && a["holdout_r_squared_vs_train_mean"].is_null() => {}
        Some("degenerate_baseline")
            if scored >= 30
                && a["holdout_baseline_rms"]
                    .as_f64()
                    .is_some_and(|n| n <= 1e-12)
                && a["holdout_r_squared_vs_train_mean"].is_null() => {}
        Some("model_unavailable")
            if scored == 0 && a["holdout_r_squared_vs_train_mean"].is_null() => {}
        _ => return Err(INVALID.into()),
    }
    Ok((primary, secondary))
}

fn checked_sample(store: &ResearchArtifactStore, root: &Value) -> Result<Vec<Value>, String> {
    let refs = root["row_pages"].as_array().ok_or(BAD_SAMPLE)?;
    let n = root["sample_rows"].as_u64().ok_or(BAD_SAMPLE)?;
    let holdout = root["holdout_rows"].as_u64().ok_or(BAD_SAMPLE)?;
    if refs.len() != 1 || n != holdout.min(50) || root["total_rows"].as_u64() != Some(n) {
        return Err(BAD_SAMPLE.into());
    }
    let id = refs[0].as_str().ok_or(BAD_SAMPLE)?;
    let rows: Vec<Value> = read_verified_result(store, id).map_err(|_| BAD_SAMPLE)?;
    if rows.len() != n as usize {
        return Err(BAD_SAMPLE.into());
    }
    let split = root["summary"]["split_index"].as_u64().ok_or(BAD_SAMPLE)?;
    let first_ms = root["primary"]["start_ms"].as_u64().ok_or(BAD_SAMPLE)?;
    let interval = root["primary"]["timeframe_ms"].as_u64().ok_or(BAD_SAMPLE)?;
    let alpha = root["summary"]["fitted_alpha"].as_f64();
    let beta = root["summary"]["fitted_beta"].as_f64();
    for (index, row) in rows.iter().enumerate() {
        let offset = if holdout <= 50 || index < 25 {
            index as u64
        } else {
            holdout - 50 + index as u64
        };
        let expected_index = split.checked_add(offset).ok_or(BAD_SAMPLE)?;
        let close = expected_index
            .checked_add(1)
            .and_then(|i| i.checked_mul(interval))
            .and_then(|ms| first_ms.checked_add(ms))
            .ok_or(BAD_SAMPLE)?;
        if !exact_sample_keys(row)
            || expected_index < 2
            || row["source_index"].as_u64() != Some(expected_index)
            || row["segment"] != "holdout"
            || row["decision_closed_ms"].as_u64() != Some(close)
            || row["predictor_closed_ms"].as_u64() != close.checked_sub(interval)
            || ![
                "primary_return",
                "lagged_secondary_return",
                "residual_return",
            ]
            .into_iter()
            .all(|key| finite_or_null(&row[key]))
        {
            return Err(BAD_SAMPLE.into());
        }
        match strict_optional_reason(&row["unavailable_reason"]).ok_or(BAD_SAMPLE)? {
            None => {
                let y = row["primary_return"].as_f64().ok_or(BAD_SAMPLE)?;
                let x = row["lagged_secondary_return"].as_f64().ok_or(BAD_SAMPLE)?;
                let residual = row["residual_return"].as_f64().ok_or(BAD_SAMPLE)?;
                let (alpha, beta) = (alpha.ok_or(BAD_SAMPLE)?, beta.ok_or(BAD_SAMPLE)?);
                let expected = y - alpha - beta * x;
                if !row["secondary_source_gap"].is_null()
                    || !expected.is_finite()
                    || (residual - expected).abs() > 1e-9 * (1.0 + expected.abs())
                {
                    return Err(BAD_SAMPLE.into());
                }
            }
            Some(
                "PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE"
                | "PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE",
            ) if row["residual_return"].is_null()
                && row["lagged_secondary_return"].is_null()
                && row["primary_return"].as_f64().is_some_and(f64::is_finite)
                && matches!(
                    row["secondary_source_gap"].as_str(),
                    Some(
                        "JOINT_NO_COMPLETED_SOURCE_BAR"
                            | "JOINT_NO_EXACT_CLOSE"
                            | "JOINT_SOURCE_VALUE_MISSING"
                            | "JOINT_SOURCE_BAR_STALE"
                    )
                ) => {}
            Some(
                "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS"
                | "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE",
            ) if row["unavailable_reason"] == root["summary"]["fit_issue"]
                && row["residual_return"].is_null()
                && row["lagged_secondary_return"]
                    .as_f64()
                    .is_some_and(f64::is_finite)
                && row["primary_return"].as_f64().is_some_and(f64::is_finite)
                && row["secondary_source_gap"].is_null() => {}
            _ => return Err(BAD_SAMPLE.into()),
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
    page: Page<'_>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if page.cursor.is_some() && view != ResearchResultView::Summary {
        return Err("INVALID_CURSOR".into());
    }
    let (primary, secondary) = checked_root(root)?;
    let checked_primary = result_integrity::checked_port(store, primary)?;
    let checked_secondary = result_integrity::checked_port(store, secondary)?;
    let rows = checked_sample(store, root)?;
    match view {
        ResearchResultView::Summary => {
            if !(1..=50).contains(&page.limit) {
                return Err("INVALID_LIMIT".into());
            }
            let offset = page.cursor.map_or(0, |token| token.offset);
            if page.cursor.is_some() && offset >= rows.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            let mut selected = rows
                .iter()
                .skip(offset)
                .take(page.limit as usize)
                .cloned()
                .collect::<Vec<_>>();
            let mut response = json!({
            "view":"summary",
            "schema":root["schema"],
            "job_id":job_id,
            "result_id":result_id,
            "expires_at_ms":expires_at_ms,
            "summary":root["summary"],
            "model":root["model"],
            "primary":primary,
            "secondary":secondary,
            "quality":root["quality"],
            "rows":[],
            "returned_rows":0,
            "sample_scope":root["sample_scope"],
            "total_rows":root["sample_rows"],
            "next_cursor":null,
            });
            loop {
                response["rows"] = json!(&selected);
                response["returned_rows"] = json!(selected.len());
                let next_offset = offset + selected.len();
                response["next_cursor"] = if next_offset < rows.len() {
                    json!(
                        cursor::Cursor::new(
                            job_id,
                            page.root_id,
                            result_id,
                            view,
                            next_offset,
                            None,
                        )
                        .encode(page.signing_key)?
                    )
                } else {
                    Value::Null
                };
                if serde_json::to_vec(&response)
                    .map_err(|error| error.to_string())?
                    .len()
                    <= SUMMARY_PAGE_BYTES
                {
                    break;
                }
                if selected.len() <= 1 {
                    return Err("RESULT_ROW_TOO_LARGE".into());
                }
                selected.pop();
            }
            Ok(response)
        }
        ResearchResultView::Export => Ok(json!({
            "view":"export",
            "schema":pair_lagged::EXPORT_SCHEMA,
            "job_id":job_id,
            "result_id":result_id,
            "expires_at_ms":expires_at_ms,
            "integrity":{
                "quality":"immutable_sources_verified_close_order_only",
                "source_artifacts":[checked_primary,checked_secondary],
                "sample_rows_checksum_verified":true,
                "sample_rows":rows.len(),
                "semantic_reexecution_verified":false,
                "historical_publication_verified":false,
                "live_forecast_verified":false,
                "predictor_availability_basis":"previous_closed_bar_only",
            },
            "summary":root["summary"],
            "model":root["model"],
            "join":"exact_closed",
            "side_effects":"none",
        })),
        _ => Err("PAIR_LAGGED_RESULT_VIEW_UNSUPPORTED".into()),
    }
}

#[cfg(test)]
mod strict_shape_tests {
    use super::*;

    fn row() -> Value {
        json!({
            "source_index": 210,
            "segment": "holdout",
            "decision_closed_ms": 63_300_000,
            "predictor_closed_ms": 63_000_000,
            "primary_return": 0.01,
            "lagged_secondary_return": 0.02,
            "residual_return": 0.0,
            "unavailable_reason": null,
            "secondary_source_gap": null,
        })
    }

    #[test]
    fn optional_reason_requires_json_null_or_string_never_scalar_or_object() {
        assert_eq!(strict_optional_reason(&Value::Null), Some(None));
        assert_eq!(
            strict_optional_reason(&json!("PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE")),
            Some(Some("PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE"))
        );
        for unexpected in [json!(0), json!(false), json!([]), json!({"kind": "gap"})] {
            assert_eq!(strict_optional_reason(&unexpected), None);
        }
    }

    #[test]
    fn lagged_sample_requires_exact_nine_typed_field_names() {
        let valid = row();
        assert!(exact_sample_keys(&valid));
        let mut extra = valid.clone();
        extra["account_id"] = json!("not_allowed");
        assert!(!exact_sample_keys(&extra));
        let mut missing = valid;
        missing
            .as_object_mut()
            .unwrap()
            .remove("secondary_source_gap");
        assert!(!exact_sample_keys(&missing));
        assert!(!exact_sample_keys(&json!([1, 2, 3])));
    }
}
