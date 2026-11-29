//! Bounded sensitivity observations over existing, independent walk-forward
//! experiments. No OOS winner is selected: different train fractions imply
//! different holdout clocks and their R² values are not ranked.
use super::{pair_sources::VerifiedPinnedSpotPair, *};
use okx_strategy_core::pair_sensitivity::SensitivityGrid;
use serde::Serialize;
use serde_json::Value;

pub(super) const RESULT_SCHEMA: &str = "okx.research.pair-return-sensitivity-result/v1";
pub(super) const EXPORT_SCHEMA: &str = "okx.research.pair-return-sensitivity-export/v1";
pub(super) const CODE_VERSION: &str = "pair-sensitivity/1.independent-expanding-return-ols";

#[derive(Serialize)]
struct SensitivityCaseReference {
    train_fraction_bps: u16,
    folds: u8,
    result_artifact: String,
}

#[derive(Serialize)]
struct SensitivitySummary<'a> {
    semantics: &'a str,
    configurations: usize,
    comparability: &'a str,
    selection: &'a str,
    forecast_verified: bool,
    stationarity: &'a str,
    price_cointegration: &'a str,
    trading_profitability: &'a str,
}

#[derive(Serialize)]
struct PinnedPortEvidence<'a> {
    instrument: &'a str,
    timeframe_ms: u64,
    start_ms: u64,
    end_ms: u64,
    dataset_artifact: &'a str,
    dataset_hash: &'a str,
    economic_basis: &'a Value,
}

#[derive(Serialize)]
struct SensitivityRoot<'a> {
    kind: &'a str,
    schema: &'a str,
    code_version: &'a str,
    quality: &'a str,
    data_mode: &'a str,
    join: &'a str,
    model: PairResidualModel,
    summary: SensitivitySummary<'a>,
    cases: Vec<SensitivityCaseReference>,
    source_proof: &'a str,
    publication_time_verified: bool,
    semantic_reexecution_verified: bool,
    primary: PinnedPortEvidence<'a>,
    secondary: PinnedPortEvidence<'a>,
    sample_scope: &'a str,
    side_effects: &'a str,
}

pub(super) fn publish(
    store: &ResearchArtifactStore,
    primary: &JointPinnedPort,
    secondary: &JointPinnedPort,
    sources: &VerifiedPinnedSpotPair,
    model: PairResidualModel,
    evaluated: SensitivityGrid,
    cancelled: impl Fn() -> bool,
) -> Result<String, String> {
    let configs = model
        .sensitivity_configs()
        .map_err(|_| "PAIR_SENSITIVITY_REQUEST_KIND_MISMATCH")?;
    let count = configs.len();
    if !(1..=8).contains(&count) || evaluated.cases.len() != count {
        return Err("PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID".into());
    }
    let mut cases = Vec::with_capacity(count);
    for (case, config) in evaluated.cases.into_iter().zip(configs) {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        if case.train_fraction_bps != config.train_fraction_bps || case.folds != config.folds {
            return Err("PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID".into());
        }
        // Reuse the independently checked, immutable v1 walk-forward
        // result rather than reimplementing its mathematics or integrity.
        let result_artifact = super::pair_walk_forward::publish(
            store,
            primary,
            secondary,
            sources,
            PairResidualModel::ExpandingWalkForwardReturnOlsV1 {
                train_fraction_bps: case.train_fraction_bps,
                folds: case.folds,
            },
            case.evaluation,
            &cancelled,
        )?;
        cases.push(SensitivityCaseReference {
            train_fraction_bps: case.train_fraction_bps,
            folds: case.folds,
            result_artifact,
        });
    }
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let first = &sources.primary;
    let second = &sources.secondary;
    let root = SensitivityRoot {
        kind: "pair_return_sensitivity",
        schema: RESULT_SCHEMA,
        code_version: CODE_VERSION,
        quality: "counterfactual_exact_closed_pair_returns_publication_time_unverified",
        data_mode: "counterfactual",
        join: "exact_closed",
        model,
        summary: SensitivitySummary {
            semantics: "independent_expanding_return_ols_sensitivity_no_selection_or_trades",
            configurations: count,
            comparability: "not_proven_distinct_train_and_holdout_clocks",
            selection: "none",
            forecast_verified: false,
            stationarity: "not_tested",
            price_cointegration: "not_applicable_to_return_ols",
            trading_profitability: "not_tested",
        },
        cases,
        source_proof: "immutable_sha256_verified_not_publication_time",
        publication_time_verified: false,
        semantic_reexecution_verified: false,
        primary: PinnedPortEvidence {
            instrument: &primary.instrument,
            timeframe_ms: primary.timeframe_ms,
            start_ms: primary.start_ms,
            end_ms: primary.end_ms,
            dataset_artifact: &first.metadata.dataset_id,
            dataset_hash: &first.metadata.dataset_hash,
            economic_basis: &first.metadata.economic_basis,
        },
        secondary: PinnedPortEvidence {
            instrument: &secondary.instrument,
            timeframe_ms: secondary.timeframe_ms,
            start_ms: secondary.start_ms,
            end_ms: secondary.end_ms,
            dataset_artifact: &second.metadata.dataset_id,
            dataset_hash: &second.metadata.dataset_hash,
            economic_basis: &second.metadata.economic_basis,
        },
        sample_scope: "independently_verified_per_case_first_last",
        side_effects: "none",
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let root =
        serde_json::to_value(root).map_err(|_| "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID")?;
    Ok(store.publish_evidence(&root).map_err(|e| e.to_string())?.0)
}
