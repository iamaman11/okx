//! Read-only analytical source binding. Reuse verified evidence for each
//! product. No exchange fetch, account access or strategy execution.
use super::{
    contracts::ExperimentInputs, dated_sources, economic_basis::EconomicBasis, experiment_sources,
    pinned_dataset, result,
};
use okx_research::{ArtifactId, ResearchArtifactStore, strategy_registry::Bar};
use okx_research_protocol::analytics::{AnalyticalProduct, JointPinnedPort, MAX_MULTIVARIATE_BARS};
use okx_strategy_core::stream::ClosedBar;
use serde::{Deserialize, Serialize};

const MISMATCH: &str = "ANALYTICAL_SOURCE_MISMATCH";
const UNAVAILABLE: &str = "ANALYTICAL_SOURCE_UNAVAILABLE";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "product", rename_all = "snake_case", deny_unknown_fields)]
enum DatedBasis {
    LinearFutures {
        base_asset: String,
        quote_currency: String,
        contract_value: String,
        contract_lot: String,
        listed_ms: u64,
        expiry_ms: u64,
        reference_capture_artifact: ArtifactId,
        delivery_capture_artifact: Option<ArtifactId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum GraphEconomicBasis {
    Existing(EconomicBasis),
    Dated(DatedBasis),
}

impl GraphEconomicBasis {
    fn product(&self) -> AnalyticalProduct {
        match self {
            Self::Existing(EconomicBasis::Spot(_)) => AnalyticalProduct::Spot,
            Self::Existing(EconomicBasis::LinearSwap(_)) => AnalyticalProduct::LinearSwap,
            Self::Dated(_) => AnalyticalProduct::LinearFutures,
        }
    }
}

/// Preserve actual data identity and, for SWAP, the input-evidence root
/// containing the reference and funding captures. Never retain a strategy
/// result as an analytical input. Dated data owns its reference/delivery links.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphSourceEvidence {
    instrument: String,
    timeframe_ms: u64,
    start_ms: u64,
    end_ms: u64,
    dataset_artifact: ArtifactId,
    dataset_hash: ArtifactId,
    economic_basis: GraphEconomicBasis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    experiment_artifact: Option<ArtifactId>,
}

impl GraphSourceEvidence {
    pub(super) fn port(&self) -> JointPinnedPort {
        JointPinnedPort {
            instrument: self.instrument.clone(),
            timeframe_ms: self.timeframe_ms,
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            artifact_id: self
                .experiment_artifact
                .as_ref()
                .unwrap_or(&self.dataset_artifact)
                .as_str()
                .into(),
        }
    }

    pub(super) fn matches(&self, port: &JointPinnedPort) -> bool {
        port.validate_analytical("graph", "source")
            .is_ok_and(|(product, _)| product == self.economic_basis.product())
            && self.instrument == port.instrument
            && self.timeframe_ms == port.timeframe_ms
            && self.start_ms == port.start_ms
            && self.end_ms == port.end_ms
            && (self.experiment_artifact.is_none()
                || self.economic_basis.product() == AnalyticalProduct::LinearSwap)
            && self
                .experiment_artifact
                .as_ref()
                .unwrap_or(&self.dataset_artifact)
                .as_str()
                == port.artifact_id
    }
}

fn closed(bars: &[Bar]) -> Result<Vec<ClosedBar>, String> {
    bars.iter()
        .map(|bar| {
            Ok(ClosedBar {
                timestamp_ms: i64::try_from(bar.time).map_err(|_| MISMATCH)?,
                open: Some(bar.open),
                high: Some(bar.high),
                low: Some(bar.low),
                close: Some(bar.close),
                volume: Some(bar.volume),
            })
        })
        .collect()
}

fn expected(port: &JointPinnedPort) -> pinned_dataset::PinnedExpected<'_> {
    pinned_dataset::PinnedExpected {
        instrument: &port.instrument,
        timeframe_ms: port.timeframe_ms,
        start_ms: port.start_ms,
        end_ms: port.end_ms,
    }
}

fn read(
    store: &ResearchArtifactStore,
    port: &JointPinnedPort,
    collect: bool,
) -> Result<(GraphSourceEvidence, Option<Vec<ClosedBar>>), String> {
    let (product, count) = port.validate_analytical("graph", "source")?;
    if count > MAX_MULTIVARIATE_BARS || i64::try_from(port.end_ms).is_err() {
        return Err("PINNED_GRAPH_BARS_LIMIT".into());
    }
    let id = ArtifactId::try_from(port.artifact_id.as_str()).map_err(|_| MISMATCH)?;
    let (dataset, hash, basis, experiment, bars) = match product {
        AnalyticalProduct::Spot => {
            let (metadata, bars) = if collect {
                let loaded = pinned_dataset::load_pinned_graph_dataset(
                    store,
                    &port.artifact_id,
                    &expected(port),
                    MAX_MULTIVARIATE_BARS as usize,
                )?;
                (loaded.metadata, Some(closed(&loaded.bars)?))
            } else {
                (
                    pinned_dataset::verify_pinned_graph_dataset(
                        store,
                        &port.artifact_id,
                        &expected(port),
                        MAX_MULTIVARIATE_BARS as usize,
                    )?,
                    None,
                )
            };
            if metadata.bar_count as u64 != count {
                return Err(MISMATCH.into());
            }
            (
                id,
                metadata.dataset_hash,
                GraphEconomicBasis::Existing(metadata.economic_basis),
                None,
                bars,
            )
        }
        AnalyticalProduct::LinearSwap => {
            #[derive(Deserialize)]
            struct SourceHeader {
                schema: String,
            }
            let header: SourceHeader = result::read_analytical_source(store, &id)?;
            if header.schema == pinned_dataset::DATASET_SCHEMA {
                let (metadata, bars) = pinned_dataset::read_direct_dataset(
                    store,
                    &port.artifact_id,
                    &expected(port),
                    collect,
                    MAX_MULTIVARIATE_BARS as usize,
                )?;
                if metadata.bar_count as u64 != count
                    || metadata.economic_basis.product() != "linear_swap"
                {
                    return Err(MISMATCH.into());
                }
                (
                    id,
                    metadata.dataset_hash,
                    GraphEconomicBasis::Existing(metadata.economic_basis),
                    None,
                    bars.as_deref().map(closed).transpose()?,
                )
            } else {
                let inputs: ExperimentInputs = result::read_analytical_source(store, &id)?;
                if inputs.instrument != port.instrument
                    || inputs.economic_basis.product() != "linear_swap"
                    || inputs.timeframe_ms != port.timeframe_ms
                    || inputs.requested_range.start_ms != port.start_ms
                    || inputs.requested_range.end_ms != port.end_ms
                    || inputs.effective_range.start_ms != port.start_ms
                    || inputs.effective_range.end_ms != port.end_ms
                    || inputs.bar_count as u64 != count
                {
                    return Err(MISMATCH.into());
                }
                let captures = experiment_sources::verify_experiment_captures(store, &inputs)?;
                let (proof, bars, _) = experiment_sources::verify_experiment_dataset(
                    store,
                    &inputs,
                    None,
                    captures.observed_rates.as_deref(),
                    collect,
                )?;
                let experiment_sources::DatasetProof::Verified {
                    dataset_hash,
                    bar_count,
                    first_bar_ms,
                    last_closed_ms,
                    ..
                } = proof;
                if bar_count as u64 != count
                    || first_bar_ms != Some(port.start_ms)
                    || last_closed_ms != Some(port.end_ms)
                {
                    return Err(MISMATCH.into());
                }
                (
                    inputs.dataset_artifact,
                    dataset_hash,
                    GraphEconomicBasis::Existing(inputs.economic_basis),
                    Some(id),
                    bars.as_deref().map(closed).transpose()?,
                )
            }
        }
        AnalyticalProduct::LinearFutures => {
            let loaded = dated_sources::verify(store, &id, collect)?;
            let window = loaded.manifest.window();
            if loaded.manifest.instrument() != port.instrument
                || window.timeframe_ms != port.timeframe_ms
                || window.start_ms != port.start_ms
                || window.end_ms != port.end_ms
                || loaded.manifest.bar_count() as u64 != count
            {
                return Err(MISMATCH.into());
            }
            let contract = loaded.contract;
            let basis = DatedBasis::LinearFutures {
                base_asset: contract.base_asset().into(),
                quote_currency: contract.quote_currency().into(),
                contract_value: contract.base_per_contract().to_string(),
                contract_lot: contract.contract_lot().to_string(),
                listed_ms: contract.listed_ms(),
                expiry_ms: contract.expiry_ms(),
                reference_capture_artifact: window.reference_capture_artifact.clone(),
                delivery_capture_artifact: window.delivery_capture_artifact.clone(),
            };
            (
                id,
                loaded.manifest.dataset_hash().to_owned(),
                GraphEconomicBasis::Dated(basis),
                None,
                loaded.bars.as_deref().map(closed).transpose()?,
            )
        }
    };
    let evidence = GraphSourceEvidence {
        instrument: port.instrument.clone(),
        timeframe_ms: port.timeframe_ms,
        start_ms: port.start_ms,
        end_ms: port.end_ms,
        dataset_artifact: dataset,
        dataset_hash: ArtifactId::try_from(hash).map_err(|_| MISMATCH)?,
        economic_basis: basis,
        experiment_artifact: experiment,
    };
    if !evidence.matches(port)
        || (collect && bars.as_ref().is_none_or(|rows| rows.len() as u64 != count))
    {
        return Err(MISMATCH.into());
    }
    Ok((evidence, bars))
}

pub(super) fn verify(store: &ResearchArtifactStore, port: &JointPinnedPort) -> Result<(), String> {
    read(store, port, false).map(|_| ())
}

pub(super) fn load(
    store: &ResearchArtifactStore,
    port: &JointPinnedPort,
) -> Result<(GraphSourceEvidence, Vec<ClosedBar>), String> {
    let (evidence, bars) = read(store, port, true)?;
    Ok((evidence, bars.ok_or(UNAVAILABLE)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_analytical_root_is_not_corruption_or_retention() {
        let temporary = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temporary.path());
        let mut port = JointPinnedPort {
            instrument: "BTC-USDT-SWAP".into(),
            timeframe_ms: 60_000,
            start_ms: 0,
            end_ms: 60_000,
            artifact_id: format!("sha256:{}", "a".repeat(64)),
        };
        assert_eq!(verify(&store, &port).unwrap_err(), UNAVAILABLE);
        port.instrument = "BTC-USD_UM-261225".into();
        assert_eq!(verify(&store, &port).unwrap_err(), UNAVAILABLE);
        port.instrument = "BTC-USDT".into();
        assert_eq!(
            verify(&store, &port).unwrap_err(),
            "PINNED_DATASET_UNAVAILABLE"
        );
    }
}
