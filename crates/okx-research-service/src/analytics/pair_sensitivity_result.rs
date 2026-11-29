//! Read-only, bounded evidence projection for a Cartesian sensitivity grid.
//! Each case is the existing fully validated walk-forward result. A different
//! training fraction changes the holdout clock; no inter-case ranking exists.
use super::{
    pair_sensitivity, pair_walk_forward_result, result::read_verified_result, result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::{PairResidualModel, ResearchResultView};
use serde_json::{Value, json};

const INVALID: &str = "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID";

pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    result_id: &str,
    expires_at_ms: Option<u64>,
    root: &Value,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    let selected_case = match cursor {
        None => None,
        Some(token) => Some(
            token
                .strip_prefix("case:")
                .filter(|value| value.len() == 1 && value.as_bytes()[0].is_ascii_digit())
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|index| *index < 8)
                .ok_or("INVALID_CURSOR")?,
        ),
    };
    if view != ResearchResultView::Summary && selected_case.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    if root["kind"] != "pair_return_sensitivity"
        || root["schema"] != pair_sensitivity::RESULT_SCHEMA
        || root["code_version"] != pair_sensitivity::CODE_VERSION
        || root["quality"] != "counterfactual_exact_closed_pair_returns_publication_time_unverified"
        || root["data_mode"] != "counterfactual"
        || root["join"] != "exact_closed"
        || root["source_proof"] != "immutable_sha256_verified_not_publication_time"
        || root["publication_time_verified"] != false
        || root["semantic_reexecution_verified"] != false
        || root["side_effects"] != "none"
        || root["sample_scope"] != "independently_verified_per_case_first_last"
        || root["summary"]["semantics"]
            != "independent_expanding_return_ols_sensitivity_no_selection_or_trades"
        || root["summary"]["selection"] != "none"
        || root["summary"]["comparability"] != "not_proven_distinct_train_and_holdout_clocks"
        || root["summary"]["forecast_verified"] != false
        || root["summary"]["stationarity"] != "not_tested"
        || root["summary"]["price_cointegration"] != "not_applicable_to_return_ols"
        || root["summary"]["trading_profitability"] != "not_tested"
    {
        return Err(INVALID.into());
    }
    let model: PairResidualModel =
        serde_json::from_value(root["model"].clone()).map_err(|_| INVALID)?;
    model.validate().map_err(|_| INVALID)?;
    let configs = model.sensitivity_configs().map_err(|_| INVALID)?;
    let count = configs.len();
    let cases = root["cases"].as_array().ok_or(INVALID)?;
    if !(1..=8).contains(&count)
        || cases.len() != count
        || selected_case.is_some_and(|index| index >= count)
        || root["summary"]["configurations"].as_u64() != Some(count as u64)
    {
        return Err(INVALID.into());
    }
    // Verify source content and economic basis on both Summary and Export.
    // Per-case children bind exactly these two ports; re-reading a case does
    // not multiply the 1M-bar source hash walk by the number of configurations.
    let checked_primary = result_integrity::checked_port(store, &root["primary"])?;
    let checked_secondary = result_integrity::checked_port(store, &root["secondary"])?;
    let mut details = Vec::with_capacity(count);
    for (index, (case, config)) in cases.iter().zip(configs).enumerate() {
        if case["train_fraction_bps"].as_u64() != Some(u64::from(config.train_fraction_bps))
            || case["folds"].as_u64() != Some(u64::from(config.folds))
        {
            return Err(INVALID.into());
        }
        let child_id = case["result_artifact"].as_str().ok_or(INVALID)?;
        let child: Value = read_verified_result(store, child_id).map_err(|_| INVALID)?;
        if child["model"]["kind"] != "expanding_walk_forward_return_ols_v1"
            || child["model"]["train_fraction_bps"] != case["train_fraction_bps"]
            || child["model"]["folds"] != case["folds"]
            || child["primary"] != root["primary"]
            || child["secondary"] != root["secondary"]
        {
            return Err(INVALID.into());
        }
        // This performs the existing fold, declared arithmetic and sampled
        // SHA/page checks; the two immutable source ports were checked once
        // above, avoiding repeated full-source verification per child.
        let inspected = pair_walk_forward_result::project(
            store,
            job_id,
            child_id,
            expires_at_ms,
            &child,
            None,
            ResearchResultView::Summary,
        )?;
        let summary = &inspected["summary"];
        let folds_evidence = &inspected["folds"];
        // A default eight-by-four matrix must stay inside the MCP response
        // budget. The child result has already been fully checked above;
        // expose compact per-fold OOS evidence by default and retain every
        // field in the selected-case projection.
        let fold_evidence = if selected_case == Some(index) {
            (*folds_evidence).clone()
        } else {
            Value::Array(
                folds_evidence
                    .as_array()
                    .ok_or(INVALID)?
                    .iter()
                    .map(|fold| {
                        json!({
                            "fold_index":fold["fold_index"],
                            "train_end_index":fold["train_end_index"],
                            "holdout_start_index":fold["holdout_start_index"],
                            "holdout_end_index":fold["holdout_end_index"],
                            "holdout_status":fold["applicability"]["holdout_status"],
                            "holdout_r_squared_vs_train_mean":fold["applicability"]["holdout_r_squared_vs_train_mean"],
                            "holdout_paired_returns":fold["holdout_paired_returns"],
                            "holdout_unavailable_returns":fold["holdout_unavailable_returns"],
                        })
                    })
                    .collect(),
            )
        };
        let sample = if selected_case == Some(index) {
            let rows = inspected["rows"].as_array().ok_or(INVALID)?;
            let mut bounded = Vec::with_capacity(usize::from(config.folds) * 2);
            for fold_rows in rows.chunks(8) {
                if fold_rows.len() != 8 {
                    return Err(INVALID.into());
                }
                bounded.push(fold_rows[0].clone());
                bounded.push(fold_rows[7].clone());
            }
            Value::Array(bounded)
        } else {
            Value::Null
        };
        details.push(json!({
            "train_fraction_bps":config.train_fraction_bps,
            "folds":config.folds,
            "result_artifact":child_id,
            "summary":summary,
            "fold_evidence":fold_evidence,
            "sample_first_last_per_fold":sample,
            "case_cursor":format!("case:{index}"),
            "sample_checksum_verified":true,
        }));
    }
    let view_name = match view {
        ResearchResultView::Summary => "summary",
        ResearchResultView::Export => "export",
        _ => return Err("PAIR_SENSITIVITY_RESULT_VIEW_UNSUPPORTED".into()),
    };
    let integrity = if view == ResearchResultView::Export {
        json!({
            "quality":"immutable_sources_and_per_case_samples_verified_publication_unverified",
            "source_artifacts":[checked_primary,checked_secondary],
            "case_samples_checksum_verified":true,
            "semantic_reexecution_verified":false,
            "historical_publication_verified":false,
            "selection":"none",
        })
    } else {
        Value::Null
    };
    let details = if let Some(index) = selected_case {
        vec![details.into_iter().nth(index).ok_or(INVALID)?]
    } else {
        details
    };
    Ok(json!({
        "view":view_name,
        "schema":if view == ResearchResultView::Export {pair_sensitivity::EXPORT_SCHEMA} else {pair_sensitivity::RESULT_SCHEMA},
        "job_id":job_id,
        "result_id":result_id,
        "expires_at_ms":expires_at_ms,
        "model":root["model"],
        "summary":root["summary"],
        "cases":details,
        "total_configurations":count,
        "primary":root["primary"],
        "secondary":root["secondary"],
        "integrity":integrity,
        "quality":root["quality"],
        "sample_scope":if selected_case.is_some() {"selected_case_first_last_per_fold"} else {"case_sample_readback_by_cursor"},
        "side_effects":"none",
        "next_cursor":null,
    }))
}
