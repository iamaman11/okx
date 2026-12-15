//! Existing typed source contracts and closed-range instrument binding.
use super::{DataAvailability, OperationShape, Source, TimeBasis, Unit};
use crate::time_series::ClosedRange;
use serde::Serialize;

/// The complete finite set of v1 Market composition input ports. These are
/// source contracts, not additional executable operators or source adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesSource {
    Open,
    High,
    Low,
    Close,
    Volume,
    OpenInterest,
    FundingRate,
}

/// Preserve v1 wire/discovery order while sharing admission semantics.
pub const SERIES_SOURCES: [SeriesSource; 7] = [
    SeriesSource::Open,
    SeriesSource::High,
    SeriesSource::Low,
    SeriesSource::Close,
    SeriesSource::Volume,
    SeriesSource::OpenInterest,
    SeriesSource::FundingRate,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesSourceAlignment {
    ClosedCandleGridNoForwardFill,
    ExactClosedBarTimestampNoForwardFill,
    SparseRealizedSettlementExactTimestampNoForwardFill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesSourceScope {
    SameInstrument,
    SwapOnlySameInstrument,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesSourceAccess {
    ReadOnlyMarketData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SeriesSourceOwner {
    #[serde(rename = "okx-research-service::analytics::market")]
    ResearchServiceMarket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesSourceVerification {
    RequestAlignmentAndBoundedArtifactIntegrity,
}

/// Denomination is not interchangeable with a numerical unit. In particular,
/// provider-native volume is not automatically a base-asset quantity, and a
/// swap contract count needs its own exchange-reference conversion evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesCurrencyBasis {
    QuotePerBase,
    NativeVolumeUnresolved,
    ContractsRequireReference,
    DimensionlessRate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeriesInstrumentProduct {
    Spot,
    Swap,
}

/// Derived from the exact request instrument, not a guessed settlement
/// currency. Inverse swap settlement remains unresolved without a verified
/// instrument reference; these fields alone confer no economic conversion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SeriesInstrumentBinding {
    pub instrument: String,
    pub base_asset: String,
    pub quote_currency: String,
    pub product: SeriesInstrumentProduct,
}

impl SeriesInstrumentBinding {
    fn parse(id: &str, index: usize) -> Result<Self, String> {
        let invalid = || format!("composition.bindings.instruments[{index}]:INVALID_INSTRUMENT");
        let parts = id.split('-').collect::<Vec<_>>();
        let product = match parts.as_slice() {
            [_, _] => SeriesInstrumentProduct::Spot,
            [_, _, suffix] if *suffix == "SWAP" => SeriesInstrumentProduct::Swap,
            _ => return Err(invalid()),
        };
        let valid_token = |token: &str| {
            !token.is_empty()
                && token.len() <= 32
                && token
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        if !valid_token(parts[0]) || !valid_token(parts[1]) || parts[0] == parts[1] {
            return Err(invalid());
        }
        Ok(Self {
            instrument: id.into(),
            base_asset: parts[0].into(),
            quote_currency: parts[1].into(),
            product,
        })
    }
}

/// An ephemeral, checked source-port binding for one instrument and closed
/// range. No second graph state is persisted; a QueryPlan derives this value
/// from the existing finite source contracts before admission/source I/O.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoundSeriesSourcePort {
    pub source: SeriesSource,
    pub version: u16,
    pub instrument: SeriesInstrumentBinding,
    pub range: ClosedRange,
    pub unit: Unit,
    pub currency_basis: SeriesCurrencyBasis,
    pub time_basis: TimeBasis,
    pub availability: DataAvailability,
    pub alignment: SeriesSourceAlignment,
    pub publication_time_verified: bool,
}

/// Declarative input-port properties. `availability` is an obligation for
/// source admission, not proof that data was historically observable. A
/// single Market query binds one instrument/closed grid; this descriptor does
/// not grant cross-instrument or cross-currency algebra.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SeriesSourceContract {
    pub id: SeriesSource,
    pub version: u16,
    pub source: Source,
    pub unit: Unit,
    pub currency_basis: SeriesCurrencyBasis,
    pub output_shape: OperationShape,
    pub time_basis: TimeBasis,
    pub availability: DataAvailability,
    pub alignment: SeriesSourceAlignment,
    pub scope: SeriesSourceScope,
    pub access: SeriesSourceAccess,
    pub owner: SeriesSourceOwner,
    pub verification: SeriesSourceVerification,
    pub publication_time_verified: bool,
    pub graph_backtest_supported: bool,
}

impl SeriesSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::High => "high",
            Self::Low => "low",
            Self::Close => "close",
            Self::Volume => "volume",
            Self::OpenInterest => "open_interest",
            Self::FundingRate => "funding_rate",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        SERIES_SOURCES
            .into_iter()
            .find(|source| source.as_str() == name)
    }

    pub const fn contract(self) -> SeriesSourceContract {
        let (source, unit, time_basis, availability, alignment, scope) = match self {
            Self::Open | Self::High | Self::Low | Self::Close => (
                Source::Candles,
                Unit::Price,
                TimeBasis::ClosedBar,
                DataAvailability::CheckedPerRequest,
                SeriesSourceAlignment::ClosedCandleGridNoForwardFill,
                SeriesSourceScope::SameInstrument,
            ),
            Self::Volume => (
                Source::Candles,
                Unit::NativeVolume,
                TimeBasis::ClosedBar,
                DataAvailability::CheckedPerRequest,
                SeriesSourceAlignment::ClosedCandleGridNoForwardFill,
                SeriesSourceScope::SameInstrument,
            ),
            Self::OpenInterest => (
                Source::OpenInterest,
                Unit::Contracts,
                TimeBasis::OpenInterestEventTimeNotPublicationTime,
                DataAvailability::HistoricalPublicationTimeUnverified,
                SeriesSourceAlignment::ExactClosedBarTimestampNoForwardFill,
                SeriesSourceScope::SwapOnlySameInstrument,
            ),
            Self::FundingRate => (
                Source::Funding,
                Unit::Ratio,
                TimeBasis::RealizedFundingEventTimeNotPublicationTime,
                DataAvailability::HistoricalPublicationTimeUnverified,
                SeriesSourceAlignment::SparseRealizedSettlementExactTimestampNoForwardFill,
                SeriesSourceScope::SwapOnlySameInstrument,
            ),
        };
        SeriesSourceContract {
            id: self,
            version: 1,
            source,
            unit,
            currency_basis: match self {
                Self::Open | Self::High | Self::Low | Self::Close => {
                    SeriesCurrencyBasis::QuotePerBase
                }
                Self::Volume => SeriesCurrencyBasis::NativeVolumeUnresolved,
                Self::OpenInterest => SeriesCurrencyBasis::ContractsRequireReference,
                Self::FundingRate => SeriesCurrencyBasis::DimensionlessRate,
            },
            output_shape: OperationShape::Series,
            time_basis,
            availability,
            alignment,
            scope,
            access: SeriesSourceAccess::ReadOnlyMarketData,
            owner: SeriesSourceOwner::ResearchServiceMarket,
            verification: SeriesSourceVerification::RequestAlignmentAndBoundedArtifactIntegrity,
            // Closed bars are finalised observations, but this metadata does
            // not assert provider publication evidence for any input series.
            publication_time_verified: false,
            // Only finalised candle columns have physical ports in Research.
            // OI/funding event times do not establish historical publication.
            graph_backtest_supported: matches!(
                self,
                Self::Open | Self::High | Self::Low | Self::Close | Self::Volume
            ),
        }
    }

    /// Product, currency and temporal identity must all be bound for every
    /// referenced port. No historical publication claim is inferred here.
    pub fn bind(
        self,
        instrument: &str,
        range: ClosedRange,
        instrument_index: usize,
    ) -> Result<BoundSeriesSourcePort, String> {
        let identity = SeriesInstrumentBinding::parse(instrument, instrument_index)?;
        let contract = self.contract();
        if matches!(contract.scope, SeriesSourceScope::SwapOnlySameInstrument)
            && identity.product != SeriesInstrumentProduct::Swap
        {
            return Err(format!(
                "composition.sources.{}:UNSUPPORTED_PRODUCT",
                self.as_str()
            ));
        }
        Ok(BoundSeriesSourcePort {
            source: self,
            version: contract.version,
            instrument: identity,
            range,
            unit: contract.unit,
            currency_basis: contract.currency_basis,
            time_basis: contract.time_basis,
            availability: contract.availability,
            alignment: contract.alignment,
            publication_time_verified: contract.publication_time_verified,
        })
    }
}

pub fn series_source_contracts() -> Vec<SeriesSourceContract> {
    SERIES_SOURCES
        .into_iter()
        .map(SeriesSource::contract)
        .collect()
}
