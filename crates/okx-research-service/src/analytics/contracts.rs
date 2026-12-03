//! Central operation contracts for Research validation and replay publication.
//! Business data remains typed through the owner; no dependency on Engine.
use okx_research::{economic_audit::ReplayEconomicAudit, strategy_registry as replay};
use okx_research_protocol::analytics::RangeMode;

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ValidationStatus {
    Validated,
    Blocked,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ValidationQuality {
    Complete,
    Partial,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CoverageState {
    Complete,
    Partial,
    Unavailable,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct NamedGridEvidence {
    pub(super) selected: okx_analysis::operators::StrategyParameters,
    pub(super) split_index: usize,
    pub(super) train_dataset_hash: String,
    pub(super) train_range: EvidenceRange,
    pub(super) warmup_bars: usize,
    pub(super) seed: u64,
    pub(super) strategy_id: String,
    pub(super) test_range: EvidenceRange,
    pub(super) train: replay::Summary,
    pub(super) variants: Vec<replay::GridCandidate>,
    pub(super) selection_warning: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct OosTrainEvidence {
    pub(super) summary: replay::Summary,
    pub(super) result_hash: String,
    pub(super) dataset_hash: String,
    pub(super) economic_audit: ReplayEconomicAudit,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct OosHoldoutEvidence {
    pub(super) summary: replay::Summary,
    pub(super) result_hash: String,
    pub(super) dataset_hash: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphOosEvidence {
    pub(super) schema: String,
    pub(super) policy: replay::GraphOosPolicy,
    pub(super) train: OosTrainEvidence,
    pub(super) holdout: OosHoldoutEvidence,
    pub(super) train_range: EvidenceRange,
    pub(super) holdout_range: EvidenceRange,
    pub(super) selection: String,
    pub(super) historical_observed: bool,
}

#[derive(serde::Serialize)]
pub(super) struct ValidationBlocked {
    pub(super) schema: &'static str,
    pub(super) status: ValidationStatus,
    pub(super) reason_code: &'static str,
    pub(super) side_effects: &'static str,
    pub(super) job_created: bool,
    pub(super) quality: ValidationQuality,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub(super) enum ValidationCoverage {
    Observed {
        instrument: String,
        source: &'static str,
        first_candle_ms: Option<u64>,
        last_candle_ms: Option<u64>,
        observed_bars: usize,
        expected_bars: u64,
        coverage: CoverageState,
        reason_code: Option<&'static str>,
        time_evidence: okx_analysis::time_series::BarCoverage,
    },
    Unavailable {
        instrument: String,
        coverage: CoverageState,
        reason_code: String,
    },
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct EvidenceRange {
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
}

#[derive(serde::Serialize)]
pub(super) struct ValidationReadback {
    pub(super) schema: &'static str,
    pub(super) status: ValidationStatus,
    pub(super) quality: ValidationQuality,
    pub(super) data_mode: &'static str,
    pub(super) historical_rules_and_fees: &'static str,
    pub(super) source_coverage: Vec<ValidationCoverage>,
    pub(super) timeframe_ms: u64,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
    pub(super) requested_range: EvidenceRange,
    pub(super) range_mode: RangeMode,
    pub(super) range_adjusted: bool,
    pub(super) expected_bars: u64,
    pub(super) side_effects: &'static str,
    pub(super) job_created: bool,
}

// New evidence is published directly from its single typed contract.
// The store hashes the serialized bytes; no legacy JSON reconstruction.
#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct ReplayManifest {
    pub(super) summary: replay::Summary,
    pub(super) dataset_hash: String,
    pub(super) hash: String,
    pub(super) code_version: String,
    pub(super) dataset_artifact: String,
    pub(super) experiment_artifact: Option<String>,
    pub(super) economic_audit: Option<ReplayEconomicAudit>,
    pub(super) producer: Option<crate::producer::Producer>,
    pub(super) grid: Option<NamedGridEvidence>,
    pub(super) trade_pages: Vec<String>,
    pub(super) equity_curve_pages: Vec<String>,
    pub(super) total_equity_points: usize,
    pub(super) total_trades: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_oos: Option<GraphOosEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_signal: Option<okx_research::graph_signal::GraphSignalSpec>,
}

pub(super) struct ReplayPublication<'a> {
    pub(super) grid: Option<NamedGridEvidence>,
    pub(super) graph_oos: Option<GraphOosEvidence>,
    pub(super) experiment: Option<&'a str>,
    pub(super) graph_signal: Option<&'a okx_research::graph_signal::GraphSignalSpec>,
    pub(super) economic_audit: Option<ReplayEconomicAudit>,
    pub(super) producer: Option<&'a crate::producer::Producer>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_has_typed_evidence_and_deterministic_identity() {
        let summary = replay::Summary {
            pnl: 1.25,
            pnl_exact: "1.25".into(),
            fees_exact: "0".into(),
            funding_exact: "0".into(),
            max_drawdown: 0.0,
            sharpe: 0.0,
            trades: 0,
            turnover: 0.0,
            fees: 0.0,
            funding: 0.0,
            benchmark: 0.0,
            assumptions: vec![],
        };
        let manifest = ReplayManifest {
            summary,
            dataset_hash: "dataset".into(),
            hash: "result".into(),
            code_version: "v1".into(),
            dataset_artifact: "sha256:dataset".into(),
            experiment_artifact: None,
            economic_audit: None,
            producer: None,
            grid: None,
            trade_pages: vec![],
            equity_curve_pages: vec![],
            total_equity_points: 0,
            total_trades: 0,
            graph_oos: None,
            graph_signal: None,
        };
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["summary"]["pnl_exact"], "1.25");
        assert!(value["economic_audit"].is_null());
        assert!(value.get("graph_oos").is_none());
        assert_eq!(bytes, serde_json::to_vec(&manifest).unwrap());
        let root =
            std::env::temp_dir().join(format!("okx-typed-replay-contract-{}", std::process::id()));
        let store = okx_research::ResearchArtifactStore::at(&root);
        let (id, path) = store.publish_evidence(&manifest).unwrap();
        assert_eq!(id, okx_research::canonical_sha256(&manifest).unwrap());
        assert_eq!(store.read_evidence(&id).unwrap(), bytes);
        let decoded: ReplayManifest = store.read_evidence_json(&id).unwrap();
        assert!(decoded == manifest);
        let mut malformed = value;
        malformed["total_trades"] = serde_json::json!("zero");
        assert!(serde_json::from_value::<ReplayManifest>(malformed).is_err());
        let mut unknown: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        unknown["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ReplayManifest>(unknown).is_err());
        std::fs::write(path, b"corrupt").unwrap();
        assert!(store.read_evidence(&id).is_err());
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unavailable_coverage_has_no_fabricated_observations() {
        let wire = serde_json::to_value(ValidationCoverage::Unavailable {
            instrument: "BTC-USDT-SWAP".into(),
            coverage: CoverageState::Unavailable,
            reason_code: "SOURCE_UNAVAILABLE".into(),
        })
        .unwrap();
        assert_eq!(wire["coverage"], "unavailable");
        assert!(wire.get("time_evidence").is_none());
        assert!(wire.get("observed_bars").is_none());
    }
}
