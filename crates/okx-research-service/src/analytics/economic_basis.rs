//! Research-owned immutable economic provenance. Reuse the existing money
//! model; these contracts describe its inputs, not a second ledger.
use okx_research::{
    ArtifactId,
    economics::{FundingBarAllocation, LinearContract, MAX_FUNDING_EVENT_GAP_MS, SpotPair},
};
use serde::{Deserialize, Serialize};

impl super::AnalyticsService {
    /// Capture the current public reference once, using the existing economic
    /// basis contract for both analytical sources and economic experiments.
    pub(super) async fn capture_linear_basis(
        &self,
        instrument: &str,
    ) -> Result<(EconomicBasis, ReferenceCapture), String> {
        let reference = self
            .sources
            .bootstrap
            .research_current_reference(instrument)
            .await
            .map_err(|e| e.to_string())?;
        if reference.instrument.contract_type.as_deref() != Some("linear") {
            return Err("UNSUPPORTED_INVERSE_CONTRACT".into());
        }
        let contract = okx_research::economics::LinearContract::from_reference(
            instrument,
            reference.instrument.contract_type.as_deref(),
            reference.instrument.contract_value.as_deref(),
            reference.instrument.contract_value_currency.as_deref(),
            reference.instrument.settle_currency.as_deref(),
        )?;
        let source_hash = okx_research::canonical_sha256(&(
            "okx.public.reference.raw/v1",
            &reference.raw_body,
        ))
        .map_err(|error| error.to_string())?;
        // Keep the captured bytes; a detached digest alone cannot be
        // independently checked after the original venue response expires.
        let source_evidence = ReferenceCapture {
            schema: ReferenceCaptureSchema::V1,
            instrument: instrument.to_owned(),
            raw_body: reference.raw_body,
            reference_generation: reference.reference_generation,
            acquired_at_ms: reference.acquired_at_ms,
            contract_type: reference.instrument.contract_type,
            contract_value: reference.instrument.contract_value,
            contract_value_currency: reference.instrument.contract_value_currency,
            settle_currency: reference.instrument.settle_currency,
        };
        let basis = EconomicBasis::linear(contract, &source_evidence, source_hash);
        Ok((basis, source_evidence))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum QuantityUnit {
    #[serde(rename = "base_asset")]
    BaseAsset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum PriceUnit {
    #[serde(rename = "quote_currency_per_base_asset")]
    QuoteCurrencyPerBaseAsset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ContractValueUnit {
    #[serde(rename = "base_asset_per_contract")]
    BaseAssetPerContract,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum SpotReferenceTime {
    #[serde(rename = "pair_name_only_no_reference_capture")]
    PairNameOnlyNoReferenceCapture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum LinearReferenceTime {
    #[serde(rename = "current_at_replay_not_historical")]
    CurrentAtReplayNotHistorical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ReplayArithmetic {
    #[serde(rename = "f64_approximation")]
    F64Approximation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum SpotFundingPolicy {
    #[serde(rename = "not_applicable_spot")]
    NotApplicableSpot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ReferenceCaptureSchema {
    #[serde(rename = "okx.research.reference-capture/v1")]
    V1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FundingCaptureSchema {
    #[serde(rename = "okx.research.funding-event-capture/v1")]
    V1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FundingSource {
    #[serde(rename = "okx/funding-rate-history")]
    OkxFundingHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FundingRateBasis {
    #[serde(rename = "realized_settlement_rate")]
    RealizedSettlementRate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FundingJoin {
    #[serde(rename = "funding_event_at_preceding_closed_bar_end_no_forward_fill")]
    PrecedingClosedBarEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FundingAllocationSchema {
    #[serde(rename = "okx.research.funding-bar-observation/v1")]
    V1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FundingAbsence {
    #[serde(rename = "no_observed_settlement_event_not_observed_zero_rate")]
    NoObservedEvent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FundingProjection {
    #[serde(rename = "unobserved_settlement_contributes_zero_cashflow_not_zero_rate_evidence")]
    ZeroCashflowNotZeroEvidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FundingValuation {
    #[serde(rename = "candle_close_proxy_not_venue_mark_price")]
    CandleCloseProxy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "product", rename_all = "snake_case")]
pub(super) enum EconomicBasis {
    Spot(SpotBasis),
    LinearSwap(Box<LinearBasis>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SpotBasis {
    instrument: String,
    base_asset: String,
    quote_currency: String,
    quantity_unit: QuantityUnit,
    price_unit: PriceUnit,
    reference_time_basis: SpotReferenceTime,
    replay_arithmetic: ReplayArithmetic,
    historical_rules_verified: bool,
    historical_fees_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    funding_policy: Option<SpotFundingPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LinearBasis {
    instrument: String,
    base_asset: String,
    quote_currency: String,
    contract_value: String,
    contract_value_unit: ContractValueUnit,
    source_ct_val: Option<String>,
    source_ct_val_ccy: Option<String>,
    source_ct_type: Option<String>,
    source_settle_currency: Option<String>,
    reference_generation: String,
    reference_acquired_at_ms: String,
    reference_capture_hash: String,
    reference_time_basis: LinearReferenceTime,
    replay_arithmetic: ReplayArithmetic,
    historical_rules_verified: bool,
    historical_fees_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference_capture_artifact: Option<ArtifactId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    funding_event_alignment: Option<FundingAlignment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    funding_capture_artifact: Option<ArtifactId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReferenceCapture {
    pub(super) schema: ReferenceCaptureSchema,
    pub(super) instrument: String,
    pub(super) raw_body: Vec<u8>,
    pub(super) reference_generation: String,
    pub(super) acquired_at_ms: String,
    pub(super) contract_type: Option<String>,
    pub(super) contract_value: Option<String>,
    pub(super) contract_value_currency: Option<String>,
    pub(super) settle_currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FundingCapture {
    pub(super) schema: FundingCaptureSchema,
    pub(super) instrument: String,
    pub(super) source: FundingSource,
    pub(super) start_ms: u64,
    pub(super) end_exclusive_ms: u64,
    pub(super) rate_basis: FundingRateBasis,
    pub(super) events: Vec<(u64, f64)>,
    pub(super) normalized_capture_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FundingAlignment {
    source: FundingSource,
    rate_basis: FundingRateBasis,
    join_semantics: FundingJoin,
    allocation_schema: FundingAllocationSchema,
    absence_semantics: FundingAbsence,
    arithmetic_projection: FundingProjection,
    valuation_price: FundingValuation,
    observed_events: usize,
    attributed_events: usize,
    pre_window_events_ignored: usize,
    observed_zero_rate_events: usize,
    bars_without_settlement: usize,
    first_event_ms: Option<u64>,
    last_event_ms: Option<u64>,
    max_observed_event_gap_ms: Option<u64>,
    max_allowed_gap_ms: u64,
    expected_events: Option<usize>,
    historical_cadence_verified: bool,
    publication_time_verified: bool,
    mark_price_verified: bool,
    normalized_source_capture_hash: String,
}

impl FundingAlignment {
    pub(super) fn from_allocation(allocation: &FundingBarAllocation, hash: String) -> Self {
        Self {
            source: FundingSource::OkxFundingHistory,
            rate_basis: FundingRateBasis::RealizedSettlementRate,
            join_semantics: FundingJoin::PrecedingClosedBarEnd,
            allocation_schema: FundingAllocationSchema::V1,
            absence_semantics: FundingAbsence::NoObservedEvent,
            arithmetic_projection: FundingProjection::ZeroCashflowNotZeroEvidence,
            valuation_price: FundingValuation::CandleCloseProxy,
            observed_events: allocation.observed_events,
            attributed_events: allocation.attributed_events,
            pre_window_events_ignored: allocation.pre_window_events,
            observed_zero_rate_events: allocation.observed_zero_rate_events,
            bars_without_settlement: allocation.bars_without_settlement,
            first_event_ms: allocation.first_event_ms,
            last_event_ms: allocation.last_event_ms,
            max_observed_event_gap_ms: allocation.max_observed_gap_ms,
            max_allowed_gap_ms: MAX_FUNDING_EVENT_GAP_MS,
            expected_events: None,
            historical_cadence_verified: false,
            publication_time_verified: false,
            mark_price_verified: false,
            normalized_source_capture_hash: hash,
        }
    }

    fn validate(&self) -> bool {
        self.expected_events.is_none()
            && !self.historical_cadence_verified
            && !self.publication_time_verified
            && !self.mark_price_verified
            && self.max_allowed_gap_ms == MAX_FUNDING_EVENT_GAP_MS
            && self
                .attributed_events
                .checked_add(self.pre_window_events_ignored)
                == Some(self.observed_events)
            && self.observed_zero_rate_events <= self.attributed_events
            && !self.normalized_source_capture_hash.is_empty()
    }
}

impl EconomicBasis {
    pub(super) fn spot(pair: SpotPair) -> Self {
        Self::Spot(SpotBasis {
            instrument: pair.instrument,
            base_asset: pair.base_asset,
            quote_currency: pair.quote_currency,
            quantity_unit: QuantityUnit::BaseAsset,
            price_unit: PriceUnit::QuoteCurrencyPerBaseAsset,
            reference_time_basis: SpotReferenceTime::PairNameOnlyNoReferenceCapture,
            replay_arithmetic: ReplayArithmetic::F64Approximation,
            historical_rules_verified: false,
            historical_fees_verified: false,
            funding_policy: None,
        })
    }

    pub(super) fn linear(
        contract: LinearContract,
        capture: &ReferenceCapture,
        hash: String,
    ) -> Self {
        Self::LinearSwap(Box::new(LinearBasis {
            instrument: contract.instrument,
            base_asset: contract.base_asset,
            quote_currency: contract.quote_currency,
            contract_value: contract.base_per_contract.to_string(),
            contract_value_unit: ContractValueUnit::BaseAssetPerContract,
            source_ct_val: capture.contract_value.clone(),
            source_ct_val_ccy: capture.contract_value_currency.clone(),
            source_ct_type: capture.contract_type.clone(),
            source_settle_currency: capture.settle_currency.clone(),
            reference_generation: capture.reference_generation.clone(),
            reference_acquired_at_ms: capture.acquired_at_ms.clone(),
            reference_capture_hash: hash,
            reference_time_basis: LinearReferenceTime::CurrentAtReplayNotHistorical,
            replay_arithmetic: ReplayArithmetic::F64Approximation,
            historical_rules_verified: false,
            historical_fees_verified: false,
            reference_capture_artifact: None,
            funding_event_alignment: None,
            funding_capture_artifact: None,
        }))
    }

    pub(super) fn instrument_id(&self) -> &str {
        match self {
            Self::Spot(basis) => &basis.instrument,
            Self::LinearSwap(basis) => &basis.instrument,
        }
    }

    pub(super) fn quote_currency(&self) -> &str {
        match self {
            Self::Spot(basis) => &basis.quote_currency,
            Self::LinearSwap(basis) => &basis.quote_currency,
        }
    }

    pub(super) fn product(&self) -> &'static str {
        match self {
            Self::Spot(_) => "spot",
            Self::LinearSwap(_) => "linear_swap",
        }
    }

    pub(super) fn linear_contract(&self) -> Result<LinearContract, String> {
        let Self::LinearSwap(basis) = self else {
            return Err("LINEAR_PRODUCT_REQUIRED".into());
        };
        LinearContract::from_reference(
            &basis.instrument,
            basis.source_ct_type.as_deref(),
            basis.source_ct_val.as_deref(),
            basis.source_ct_val_ccy.as_deref(),
            basis.source_settle_currency.as_deref(),
        )
    }

    pub(super) fn set_spot_funding_policy(&mut self) -> Result<(), String> {
        match self {
            Self::Spot(basis) => {
                basis.funding_policy = Some(SpotFundingPolicy::NotApplicableSpot);
                Ok(())
            }
            Self::LinearSwap(_) => Err("REPLAY_ECONOMIC_BASIS_MISMATCH".into()),
        }
    }

    pub(super) fn set_funding_alignment(
        &mut self,
        alignment: FundingAlignment,
    ) -> Result<(), String> {
        match self {
            Self::LinearSwap(basis) => {
                basis.funding_event_alignment = Some(alignment);
                Ok(())
            }
            Self::Spot(_) => Err("REPLAY_ECONOMIC_BASIS_MISMATCH".into()),
        }
    }

    pub(super) fn bind_reference_capture(&mut self, id: String) -> Result<(), String> {
        match self {
            Self::LinearSwap(basis) => {
                basis.reference_capture_artifact =
                    Some(ArtifactId::try_from(id).map_err(|error| error.to_string())?);
                Ok(())
            }
            Self::Spot(_) => Err("REPLAY_ECONOMIC_BASIS_MISMATCH".into()),
        }
    }

    pub(super) fn bind_funding_capture(&mut self, id: String) -> Result<(), String> {
        match self {
            Self::LinearSwap(basis) if basis.funding_event_alignment.is_some() => {
                basis.funding_capture_artifact =
                    Some(ArtifactId::try_from(id).map_err(|error| error.to_string())?);
                Ok(())
            }
            _ => Err("REPLAY_ECONOMIC_BASIS_MISMATCH".into()),
        }
    }

    pub(super) fn reference_capture_id(&self) -> Option<&ArtifactId> {
        match self {
            Self::Spot(_) => None,
            Self::LinearSwap(basis) => basis.reference_capture_artifact.as_ref(),
        }
    }

    pub(super) fn verify_reference_capture(
        &self,
        capture: &ReferenceCapture,
    ) -> Result<(), String> {
        let invalid = || "EXPERIMENT_PROVENANCE_MISMATCH".to_owned();
        let Self::LinearSwap(basis) = self else {
            return Err(invalid());
        };
        let hash =
            okx_research::canonical_sha256(&("okx.public.reference.raw/v1", &capture.raw_body))
                .map_err(|error| error.to_string())?;
        if basis.instrument != capture.instrument
            || basis.reference_generation != capture.reference_generation
            || basis.reference_acquired_at_ms != capture.acquired_at_ms
            || basis.source_ct_val_ccy != capture.contract_value_currency
            || basis.source_ct_type != capture.contract_type
            || basis.source_settle_currency != capture.settle_currency
            || basis.source_ct_val != capture.contract_value
            || basis.reference_capture_hash != hash
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn funding_evidence(
        &self,
    ) -> Result<Option<(&ArtifactId, &FundingAlignment)>, String> {
        match self {
            Self::Spot(_) => Ok(None),
            Self::LinearSwap(basis) => match (
                &basis.funding_capture_artifact,
                &basis.funding_event_alignment,
            ) {
                (None, None) => Ok(None),
                (Some(id), Some(alignment)) => Ok(Some((id, alignment))),
                _ => Err("EXPERIMENT_FUNDING_MISMATCH".into()),
            },
        }
    }

    pub(super) fn validate_execution(
        &self,
        execution: &okx_research::strategy_registry::ReplayExecution,
    ) -> Result<(), String> {
        use okx_research::strategy_registry::Mechanics;
        let invalid = || "REPLAY_ECONOMIC_BASIS_MISMATCH".to_owned();
        let valid = match (self, &execution.mechanics) {
            (Self::Spot(basis), Mechanics::Spot) => {
                execution.costs.observed_funding == basis.funding_policy.is_some()
            }
            (
                Self::LinearSwap(basis),
                Mechanics::Linear {
                    contract_multiplier,
                },
            ) => {
                let contract = self.linear_contract().map_err(|_| invalid())?;
                *contract_multiplier == contract.multiplier_f64().map_err(|_| invalid())?
                    && execution.costs.observed_funding == basis.funding_event_alignment.is_some()
            }
            _ => false,
        };
        if !valid
            || execution.historical_observed
            || execution.historical_rules
            || execution.historical_fees
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn dataset_basis(&self) -> Self {
        let mut basis = self.clone();
        if let Self::LinearSwap(linear) = &mut basis {
            linear.reference_capture_artifact = None;
            linear.funding_capture_artifact = None;
        }
        basis
    }

    /// Dataset publication deliberately precedes capture-link binding.
    /// A replay experiment, unlike that dataset, must retain its source links.
    pub(super) fn validate_experiment(&self, instrument: &str) -> Result<(), String> {
        let invalid = || "REPLAY_ECONOMIC_BASIS_MISMATCH".to_owned();
        if self.instrument_id() != instrument {
            return Err(invalid());
        }
        let valid = match self {
            Self::Spot(basis) => {
                let pair = SpotPair::from_instrument(instrument).map_err(|_| invalid())?;
                basis.base_asset == pair.base_asset
                    && basis.quote_currency == pair.quote_currency
                    && !basis.historical_rules_verified
                    && !basis.historical_fees_verified
            }
            Self::LinearSwap(basis) => {
                let contract = self.linear_contract().map_err(|_| invalid())?;
                basis.base_asset == contract.base_asset
                    && basis.quote_currency == contract.quote_currency
                    && basis.contract_value == contract.base_per_contract.to_string()
                    && !basis.reference_generation.is_empty()
                    && basis
                        .reference_acquired_at_ms
                        .parse::<u64>()
                        .is_ok_and(|ms| ms > 0)
                    && !basis.reference_capture_hash.is_empty()
                    && basis.reference_capture_artifact.is_some()
                    && basis.funding_event_alignment.is_some()
                        == basis.funding_capture_artifact.is_some()
                    && basis
                        .funding_event_alignment
                        .as_ref()
                        .is_none_or(FundingAlignment::validate)
                    && !basis.historical_rules_verified
                    && !basis.historical_fees_verified
            }
        };
        if !valid {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn economic_basis_distinguishes_products_and_requires_capture_links() {
        let spot = EconomicBasis::spot(SpotPair::from_instrument("BTC-USDT").unwrap());
        spot.validate_experiment("BTC-USDT").unwrap();
        let value = serde_json::to_value(&spot).unwrap();
        let decoded: EconomicBasis = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(decoded, spot);
        let mut wrong = value.clone();
        wrong["contract_value"] = json!("1");
        assert!(serde_json::from_value::<EconomicBasis>(wrong).is_err());
        let mut wrong = value;
        wrong["quantity_unit"] = json!("contracts");
        assert!(serde_json::from_value::<EconomicBasis>(wrong).is_err());

        let capture = ReferenceCapture {
            schema: ReferenceCaptureSchema::V1,
            instrument: "BTC-USDT-SWAP".into(),
            raw_body: vec![1, 2, 3],
            reference_generation: "generation".into(),
            acquired_at_ms: "1000".into(),
            contract_type: Some("linear".into()),
            contract_value: Some("0.01".into()),
            contract_value_currency: Some("BTC".into()),
            settle_currency: Some("USDT".into()),
        };
        let contract = LinearContract::from_reference(
            &capture.instrument,
            capture.contract_type.as_deref(),
            capture.contract_value.as_deref(),
            capture.contract_value_currency.as_deref(),
            capture.settle_currency.as_deref(),
        )
        .unwrap();
        let mut basis = EconomicBasis::linear(contract, &capture, "reference-hash".into());
        assert!(basis.validate_experiment(&capture.instrument).is_err());
        basis
            .bind_reference_capture(format!("sha256:{}", "a".repeat(64)))
            .unwrap();
        basis.validate_experiment(&capture.instrument).unwrap();
        let value = serde_json::to_value(&basis).unwrap();
        assert_eq!(value["contract_value"], "0.01");
        assert_eq!(
            serde_json::from_value::<EconomicBasis>(value).unwrap(),
            basis
        );
    }
}
