//! Bounded immutable lagged-return OLS readback and negative tamper checks.
//! A sampled checksum is not semantic replay of all aggregate statistics.
use super::{cursor, pair_contracts::*, pair_lagged, result::read_bounded_evidence, result_integrity};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::{PairResidualModel, ResearchResultView};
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

fn finite(value: Option<f64>) -> bool {
    value.is_none_or(f64::is_finite)
}

pub(super) fn validate(root: &LaggedRoot) -> Result<(), String> {
    let PairResidualModel::LaggedReturnOlsV1 { train_fraction_bps } = root.model else {
        return Err(INVALID.into());
    };
    root.model.validate().map_err(|_| INVALID)?;
    let s = &root.summary;
    if root.kind != "pair_return_lagged_ols"
        || root.schema != pair_lagged::RESULT_SCHEMA
        || root.code_version != pair_lagged::CODE_VERSION
        || root.quality != "counterfactual_close_order_only_publication_time_unverified"
        || root.data_mode != "counterfactual"
        || root.join != "exact_closed"
        || root.source_proof != "immutable_sha256_verified_not_publication_time"
        || root.publication_time_verified
        || root.semantic_reexecution_verified
        || root.side_effects != "none"
        || root.sample_scope != "holdout_head_25_tail_25_lagged_predictor"
        || s.semantics != "one_prior_closed_bar_return_ols_oos_no_live_publication_proof_or_trades"
        || s.availability_basis != "closed_bar_order_assumption_not_venue_publication_time"
        || !s.forecast_structure_causal
        || s.historical_publication_verified
        || s.live_forecast_verified
        || s.stationarity != "not_tested"
        || s.price_cointegration != "not_applicable_to_return_ols"
        || s.trading_profitability != "not_tested"
        || s.predictor_lag_bars != 1
        || s.train_fraction_bps != train_fraction_bps
        || s.primary_return_unit != "ratio"
        || s.lagged_secondary_return_unit != "ratio"
        || s.residual_unit != "ratio"
        || s.alpha_unit != "ratio"
        || s.beta_unit != "coefficient"
    {
        return Err(INVALID.into());
    }
    let primary = &root.primary;
    let start = primary.start_ms;
    let end = primary.end_ms;
    let timeframe = primary.timeframe_ms;
    if timeframe == 0 || root.secondary.timeframe_ms != timeframe {
        return Err(INVALID.into());
    }
    let n = end.checked_sub(start)
        .filter(|span| *span > 0 && *span % timeframe == 0)
        .ok_or(INVALID)? / timeframe;
    let n = usize::try_from(n).map_err(|_| INVALID)?;
    let split = n.checked_mul(usize::from(train_fraction_bps))
        .map(|n| n / 10_000).ok_or(INVALID)?;
    let holdout = n.checked_sub(split).ok_or(INVALID)?;
    let predictor = &s.predictor_coverage;
    let eligible_start = start.checked_add(timeframe.checked_mul(3).ok_or(INVALID)?)
        .ok_or(INVALID)?;
    if predictor.total_target_bars != n
        || predictor.warmup_bars != 2
        || predictor.matched_predictors.checked_add(predictor.unavailable_predictors)
            .and_then(|count| count.checked_add(2)) != Some(n)
        || (predictor.unavailable_predictors == 0) != predictor.first_unavailable_target_ms.is_none()
        || predictor.first_unavailable_target_ms.is_some_and(|ms| {
            ms < eligible_start || ms > end || (ms - start) % timeframe != 0
        })
        || split < 33
        || holdout < 30
        || s.total_decisions != n
        || s.split_index != split
        || s.holdout_decisions != holdout
        || root.holdout_rows != holdout
        || s.holdout_paired_returns.checked_add(s.holdout_unavailable_returns) != Some(holdout)
        || s.raw_source_exact_closed_observations > n
        || s.train_valid_pairs >= split
        || Some(s.split_closed_ms) != (split as u64).checked_mul(timeframe).and_then(|ms| start.checked_add(ms))
        || ![s.mean_residual, s.rms_residual, s.max_abs_residual, s.fitted_alpha, s.fitted_beta]
            .into_iter().all(finite)
        || s.fit_status != FitStatus::from_issue(s.fit_issue)
    {
        return Err(INVALID.into());
    }
    if s.fit_issue.is_none() {
        if s.fitted_alpha.is_none()
            || s.fitted_beta.is_none_or(|value| value.abs() > PairResidualModel::MAX_ABS_BETA)
        {
            return Err(INVALID.into());
        }
    } else if s.fitted_alpha.is_some() || s.fitted_beta.is_some() || s.holdout_paired_returns != 0 {
        return Err(INVALID.into());
    }
    let a = &s.applicability;
    let scored = a.holdout_scored_pairs;
    if scored != s.holdout_paired_returns
        || a.holdout_model_rms != s.rms_residual
        || ![a.train_r_squared, a.train_mean_primary_return, a.holdout_baseline_rms,
            a.holdout_model_rms, a.holdout_r_squared_vs_train_mean].into_iter().all(finite)
    {
        return Err(INVALID.into());
    }
    match a.holdout_status {
        HoldoutStatus::Available => {
            let baseline = a.holdout_baseline_rms.ok_or(INVALID)?;
            let rms = a.holdout_model_rms.ok_or(INVALID)?;
            let score = a.holdout_r_squared_vs_train_mean.ok_or(INVALID)?;
            let expected = 1.0 - (rms / baseline).powi(2);
            if scored < 30 || baseline <= 1e-12 || !expected.is_finite()
                || (score - expected).abs() > 1e-8 * (1.0 + expected.abs())
            {
                return Err(INVALID.into());
            }
        }
        HoldoutStatus::InsufficientHoldoutPairs
            if scored < 30 && a.holdout_r_squared_vs_train_mean.is_none() => {}
        HoldoutStatus::DegenerateBaseline
            if scored >= 30 && a.holdout_baseline_rms.is_some_and(|n| n <= 1e-12)
                && a.holdout_r_squared_vs_train_mean.is_none() => {}
        HoldoutStatus::ModelUnavailable
            if scored == 0 && a.holdout_r_squared_vs_train_mean.is_none() => {}
        _ => return Err(INVALID.into()),
    }
    Ok(())
}

fn checked_sample(store: &ResearchArtifactStore, root: &LaggedRoot) -> Result<Vec<LaggedSample>, String> {
    let n = root.sample_rows;
    let holdout = root.holdout_rows;
    if n != holdout.min(50) || root.total_rows != n {
        return Err(BAD_SAMPLE.into());
    }
    let rows: Vec<LaggedSample> = read_bounded_evidence(store, &root.row_pages[0]).map_err(|_| BAD_SAMPLE)?;
    if rows.len() != n {
        return Err(BAD_SAMPLE.into());
    }
    let s = &root.summary;
    let interval = root.primary.timeframe_ms;
    for (index, row) in rows.iter().enumerate() {
        let offset = if holdout <= 50 || index < 25 {
            index
        } else {
            holdout - 50 + index
        };
        let expected_index = s.split_index.checked_add(offset).ok_or(BAD_SAMPLE)?;
        let close = (expected_index as u64).checked_add(1)
            .and_then(|i| i.checked_mul(interval))
            .and_then(|ms| root.primary.start_ms.checked_add(ms))
            .ok_or(BAD_SAMPLE)?;
        if expected_index < 2
            || row.source_index != expected_index
            || row.decision_closed_ms != close
            || Some(row.predictor_closed_ms) != close.checked_sub(interval)
            || ![row.primary_return, row.lagged_secondary_return, row.residual_return].into_iter().all(finite)
        {
            return Err(BAD_SAMPLE.into());
        }
        match row.unavailable_reason {
            None => {
                let y = row.primary_return.ok_or(BAD_SAMPLE)?;
                let x = row.lagged_secondary_return.ok_or(BAD_SAMPLE)?;
                let residual = row.residual_return.ok_or(BAD_SAMPLE)?;
                let alpha = s.fitted_alpha.ok_or(BAD_SAMPLE)?;
                let beta = s.fitted_beta.ok_or(BAD_SAMPLE)?;
                let expected = y - alpha - beta * x;
                if row.secondary_source_gap.is_some() || !expected.is_finite()
                    || (residual - expected).abs() > 1e-9 * (1.0 + expected.abs())
                {
                    return Err(BAD_SAMPLE.into());
                }
            }
            Some(RowGap::PreviousSourceUnavailable | RowGap::CurrentSourceUnavailable)
                if row.residual_return.is_none()
                    && row.lagged_secondary_return.is_none()
                    && row.primary_return.is_some()
                    && row.secondary_source_gap.is_some() => {}
            Some(reason) if reason.fit_issue().is_some()
                && reason.fit_issue() == s.fit_issue
                && row.residual_return.is_none()
                && row.lagged_secondary_return.is_some()
                && row.primary_return.is_some()
                && row.secondary_source_gap.is_none() => {}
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
    root: &LaggedRoot,
    page: Page<'_>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if page.cursor.is_some() && view != ResearchResultView::Summary {
        return Err("INVALID_CURSOR".into());
    }
    validate(root)?;
    let primary = &root.primary;
    let secondary = &root.secondary;
    let checked_primary = result_integrity::checked_typed_port(store, primary)?;
    let checked_secondary = result_integrity::checked_typed_port(store, secondary)?;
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
            "schema":root.schema,
            "job_id":job_id,
            "result_id":result_id,
            "expires_at_ms":expires_at_ms,
            "summary":root.summary,
            "model":root.model,
            "primary":primary,
            "secondary":secondary,
            "quality":root.quality,
            "rows":[],
            "returned_rows":0,
            "sample_scope":root.sample_scope,
            "total_rows":root.sample_rows,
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
            "summary":root.summary,
            "model":root.model,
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
    fn typed_sample_rejects_missing_extra_and_unknown_reason() {
        let valid = row();
        assert!(serde_json::from_value::<LaggedSample>(valid.clone()).is_ok());
        for unexpected in [json!(0), json!(false), json!([]), json!({"kind": "gap"}), json!("UNKNOWN_REASON")] {
            let mut invalid = valid.clone();
            invalid["unavailable_reason"] = unexpected;
            assert!(serde_json::from_value::<LaggedSample>(invalid).is_err());
        }
        let mut extra = valid.clone();
        extra["account_id"] = json!("not_allowed");
        assert!(serde_json::from_value::<LaggedSample>(extra).is_err());
        let mut missing = valid;
        missing.as_object_mut().unwrap().remove("secondary_source_gap");
        assert!(serde_json::from_value::<LaggedSample>(missing).is_err());
    }
}
