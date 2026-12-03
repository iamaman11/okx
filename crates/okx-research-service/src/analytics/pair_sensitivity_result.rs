//! Bounded independent sensitivity evidence; no inter-case ranking.
use super::{
    pair_contracts::{SensitivityRoot, WalkForwardRoot},
    pair_sensitivity, pair_walk_forward_result,
    result::read_bounded_evidence,
    result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::{PairResidualModel, ResearchResultView};
use serde_json::{Value, json};

const INVALID: &str = "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID";

pub(super) fn validate(root: &SensitivityRoot) -> Result<(), String> {
    if root.kind != "pair_return_sensitivity"
        || root.schema != pair_sensitivity::RESULT_SCHEMA
        || root.code_version != pair_sensitivity::CODE_VERSION
        || root.quality != "counterfactual_exact_closed_pair_returns_publication_time_unverified"
        || root.data_mode != "counterfactual"
        || root.join != "exact_closed"
        || root.source_proof != "immutable_sha256_verified_not_publication_time"
        || root.publication_time_verified
        || root.semantic_reexecution_verified
        || root.side_effects != "none"
        || root.sample_scope != "independently_verified_per_case_first_last"
        || root.summary.semantics
            != "independent_expanding_return_ols_sensitivity_no_selection_or_trades"
        || root.summary.selection != "none"
        || root.summary.comparability != "not_proven_distinct_train_and_holdout_clocks"
        || root.summary.forecast_verified
        || root.summary.stationarity != "not_tested"
        || root.summary.price_cointegration != "not_applicable_to_return_ols"
        || root.summary.trading_profitability != "not_tested"
    {
        return Err(INVALID.into());
    }
    root.model.validate().map_err(|_| INVALID)?;
    let configs = root.model.sensitivity_configs().map_err(|_| INVALID)?;
    let count = configs.len();
    if !(1..=8).contains(&count)
        || root.cases.len() != count
        || root.summary.configurations != count
        || root.cases.iter().zip(configs).any(|(case, config)| {
            case.train_fraction_bps != config.train_fraction_bps || case.folds != config.folds
        })
    {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    result_id: &str,
    expires_at_ms: Option<u64>,
    root: &SensitivityRoot,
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
    validate(root)?;
    let count = root.cases.len();
    if selected_case.is_some_and(|index| index >= count) {
        return Err(INVALID.into());
    }
    let checked_primary = result_integrity::checked_typed_port(store, &root.primary)?;
    let checked_secondary = result_integrity::checked_typed_port(store, &root.secondary)?;
    let mut details = Vec::with_capacity(count);
    for (index, case) in root.cases.iter().enumerate() {
        let child: WalkForwardRoot =
            read_bounded_evidence(store, &case.result_artifact).map_err(|_| INVALID)?;
        if child.model
            != (PairResidualModel::ExpandingWalkForwardReturnOlsV1 {
                train_fraction_bps: case.train_fraction_bps,
                folds: case.folds,
            })
            || child.primary != root.primary
            || child.secondary != root.secondary
        {
            return Err(INVALID.into());
        }
        // Verify each child natively. Never parse a public Summary to obtain
        // internal fold evidence or reread the same source trees per case.
        pair_walk_forward_result::validate(&child)?;
        let rows = pair_walk_forward_result::checked_sample(store, &child)?;
        if selected_case.is_some_and(|selected| selected != index) {
            continue;
        }
        let fold_evidence = if selected_case == Some(index) {
            serde_json::to_value(&child.folds).map_err(|_| INVALID)?
        } else {
            Value::Array(child.folds.iter().map(|fold| json!({
                "fold_index":fold.fold_index,
                "train_end_index":fold.train_end_index,
                "holdout_start_index":fold.holdout_start_index,
                "holdout_end_index":fold.holdout_end_index,
                "holdout_status":fold.applicability.holdout_status,
                "holdout_r_squared_vs_train_mean":fold.applicability.holdout_r_squared_vs_train_mean,
                "holdout_paired_returns":fold.holdout_paired_returns,
                "holdout_unavailable_returns":fold.holdout_unavailable_returns,
            })).collect())
        };
        let sample = if selected_case == Some(index) {
            let mut bounded = Vec::with_capacity(usize::from(case.folds) * 2);
            for fold_rows in rows.chunks(8) {
                if fold_rows.len() != 8 {
                    return Err(INVALID.into());
                }
                bounded.push(&fold_rows[0]);
                bounded.push(&fold_rows[7]);
            }
            serde_json::to_value(bounded).map_err(|_| INVALID)?
        } else {
            Value::Null
        };
        details.push(json!({
            "train_fraction_bps":case.train_fraction_bps,
            "folds":case.folds,
            "result_artifact":case.result_artifact,
            "summary":child.summary,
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
    Ok(json!({
        "view":view_name,
        "schema":if view == ResearchResultView::Export {pair_sensitivity::EXPORT_SCHEMA} else {pair_sensitivity::RESULT_SCHEMA},
        "job_id":job_id,
        "result_id":result_id,
        "expires_at_ms":expires_at_ms,
        "model":root.model,
        "summary":root.summary,
        "cases":details,
        "total_configurations":count,
        "primary":root.primary,
        "secondary":root.secondary,
        "integrity":integrity,
        "quality":root.quality,
        "sample_scope":if selected_case.is_some() {"selected_case_first_last_per_fold"} else {"case_sample_readback_by_cursor"},
        "side_effects":"none",
        "next_cursor":null,
    }))
}
