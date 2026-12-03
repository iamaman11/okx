//! Bounded sensitivity observations over existing, independent walk-forward
//! experiments. No OOS winner is selected: different train fractions imply
//! different holdout clocks and their R² values are not ranked.
use super::{
    pair_contracts::*,
    pair_sources::{PinnedPortEvidence, VerifiedPinnedSpotPair},
    *,
};
use okx_strategy_core::pair_sensitivity::SensitivityGrid;

pub(super) const RESULT_SCHEMA: &str = "okx.research.pair-return-sensitivity-result/v1";
pub(super) const EXPORT_SCHEMA: &str = "okx.research.pair-return-sensitivity-export/v1";
pub(super) const CODE_VERSION: &str = "pair-sensitivity/1.independent-expanding-return-ols";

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
            result_artifact: ArtifactId::try_from(result_artifact)
                .map_err(|error| error.to_string())?,
        });
    }
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let first = &sources.primary;
    let second = &sources.secondary;
    let root = SensitivityRoot {
        kind: "pair_return_sensitivity".into(),
        schema: RESULT_SCHEMA.into(),
        code_version: CODE_VERSION.into(),
        quality: "counterfactual_exact_closed_pair_returns_publication_time_unverified".into(),
        data_mode: "counterfactual".into(),
        join: "exact_closed".into(),
        model,
        summary: SensitivitySummary {
            semantics: "independent_expanding_return_ols_sensitivity_no_selection_or_trades".into(),
            configurations: count,
            comparability: "not_proven_distinct_train_and_holdout_clocks".into(),
            selection: "none".into(),
            forecast_verified: false,
            stationarity: "not_tested".into(),
            price_cointegration: "not_applicable_to_return_ols".into(),
            trading_profitability: "not_tested".into(),
        },
        cases,
        source_proof: "immutable_sha256_verified_not_publication_time".into(),
        publication_time_verified: false,
        semantic_reexecution_verified: false,
        primary: PinnedPortEvidence::new(primary, first)?,
        secondary: PinnedPortEvidence::new(secondary, second)?,
        sample_scope: "independently_verified_per_case_first_last".into(),
        side_effects: "none".into(),
    };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    super::pair_sensitivity_result::validate(&root)?;
    Ok(store.publish_evidence(&root).map_err(|e| e.to_string())?.0)
}
