//! Research-owned Market rows and source proof DTOs. Wire null means unavailable;
//! an omitted field means the corresponding source or computation was not requested.
use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum MarketMetric {
    Number(f64),
    Boolean(bool),
}

/// Market projects both scalar and composition dimensions. Shared dimensions
/// retain the compiler-owned Unit; base_quantity is a distinct scalar wire unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum MarketUnit {
    Shared(okx_analysis::query_plan::Unit),
    ScalarBaseQuantity(BaseQuantityUnit),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum BaseQuantityUnit {
    BaseQuantity,
}

impl From<okx_analysis::operators::ScalarOutputUnit> for MarketUnit {
    fn from(unit: okx_analysis::operators::ScalarOutputUnit) -> Self {
        use okx_analysis::{operators::ScalarOutputUnit as Scalar, query_plan::Unit};
        Self::Shared(match unit {
            Scalar::Ratio => Unit::Ratio,
            Scalar::AnnualizedRatio => Unit::AnnualizedRatio,
            Scalar::Coefficient => Unit::Coefficient,
            Scalar::Price => Unit::Price,
            Scalar::Index => Unit::Index,
            Scalar::Bps => Unit::Bps,
            Scalar::QuoteCurrency => Unit::QuoteCurrency,
            Scalar::BaseQuantity => {
                return Self::ScalarBaseQuantity(BaseQuantityUnit::BaseQuantity);
            }
        })
    }
}

/// V1 committed to the old dynamic JSON row; it must not attest the V2 row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum MetricProofSchema {
    #[serde(rename = "okx.market.composition-metric-reexecution/v2")]
    V2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MarketQuality {
    Complete,
    Partial,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MarketParameters {
    pub(super) ema_period: Option<f64>,
    pub(super) atr_period: Option<f64>,
    pub(super) rsi_period: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CompositionStatus {
    Unavailable,
    RetrospectivePublicationUnverified,
    AvailableAtClosedBar,
}

fn present_nullable<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

fn required_nullable<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum MarketIssueReason {
    SourceObservationMissing,
    NonFiniteResult,
    Warmup,
    ZeroVariance,
    DivisionByZero,
    NonPositiveReturnInput,
    OutcomeUnconfirmed,
    EventNotTriggered,
    CandleRangeIncompleteOrGapped,
    OiRangeIncompleteOrGapped,
    FundingSourceUnavailable,
    CausalPublicationTimeUnverified,
    MissingInputOrWarmup,
}

impl MarketIssueReason {
    pub(super) fn from_causal(reason: &str) -> Result<Self, String> {
        match reason {
            "SOURCE_OBSERVATION_MISSING" => Ok(Self::SourceObservationMissing),
            "NON_FINITE_RESULT" => Ok(Self::NonFiniteResult),
            "WARMUP" => Ok(Self::Warmup),
            "ZERO_VARIANCE" => Ok(Self::ZeroVariance),
            "DIVISION_BY_ZERO" => Ok(Self::DivisionByZero),
            "NON_POSITIVE_RETURN_INPUT" => Ok(Self::NonPositiveReturnInput),
            "OUTCOME_UNCONFIRMED" => Ok(Self::OutcomeUnconfirmed),
            "EVENT_NOT_TRIGGERED" => Ok(Self::EventNotTriggered),
            _ => Err("UNKNOWN_COMPOSITION_NULL_CAUSE".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum MarketIssue {
    SourceGap {
        source: NormalizedSourceKind,
        reason: MarketIssueReason,
        #[serde(
            default,
            deserialize_with = "present_nullable",
            skip_serializing_if = "Option::is_none"
        )]
        first_missing_ms: Option<Option<u64>>,
        #[serde(deserialize_with = "required_nullable")]
        origin_step: Option<String>,
        #[serde(deserialize_with = "required_nullable")]
        origin_event_ms: Option<u64>,
        #[serde(deserialize_with = "required_nullable")]
        causal_null_reason: Option<MarketIssueReason>,
    },
    SourceUnavailable {
        source: NormalizedSourceKind,
        reason: MarketIssueReason,
    },
    NullOrigin {
        reason: MarketIssueReason,
        origin_step: String,
        origin_event_ms: Option<u64>,
    },
    Reason {
        reason: MarketIssueReason,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompositionQuality {
    pub(super) status: CompositionStatus,
    pub(super) dependencies: BTreeSet<okx_analysis::query_plan::Source>,
    pub(super) issues: Vec<MarketIssue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum SourceIntegritySchema {
    #[serde(rename = "okx.market.composition-source-integrity/v1")]
    V1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum SourceProofKind {
    #[serde(rename = "bounded_chunk_read_identity_and_reconstructed_canonical_capture_hash")]
    BoundedChunkReadIdentityAndReconstructedCanonicalCaptureHash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum VerifiedCaptureQuality {
    #[serde(rename = "verified_normalized_capture")]
    VerifiedNormalizedCapture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum StorageIoScope {
    #[serde(rename = "source_hash_reconstruction_only")]
    SourceHashReconstructionOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ReplayInputKind {
    #[serde(rename = "independently_reloaded_verified_pages")]
    IndependentlyReloadedVerifiedPages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ExcludedBarBasis {
    #[serde(rename = "recorded_source_adapter_metadata")]
    RecordedSourceAdapterMetadata,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ClosedBarAvailability {
    #[serde(rename = "after_close")]
    AfterClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum CorrelationBasis {
    #[serde(rename = "aligned_closed_bar_log_returns")]
    AlignedClosedBarLogReturns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum CorrelationAvailability {
    #[serde(rename = "candle_close_boundary")]
    CandleCloseBoundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum JoinSemantics {
    #[serde(rename = "exact_event_timestamp_no_forward_fill")]
    EventTimestamp,
    #[serde(rename = "exact_closed_bar_timestamp_no_forward_fill")]
    ClosedBarTimestamp,
    #[serde(rename = "exact_event_time_no_forward_fill")]
    EventTime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SourceAlignment {
    pub(super) join_semantics: JoinSemantics,
    pub(super) expected_observations: usize,
    pub(super) observed_candle_observations: usize,
    pub(super) observed_oi_observations: usize,
    pub(super) aligned_observations: usize,
    pub(super) paired_return_observations: usize,
    pub(super) first_unaligned_ms: Option<u64>,
    pub(super) oi_off_grid_events: Option<usize>,
    pub(super) oi_first_off_grid_ms: Option<u64>,
    pub(super) oi_publication_time_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FundingEventAlignment {
    pub(super) join_semantics: JoinSemantics,
    pub(super) rate_basis: FundingRateBasis,
    pub(super) observed_events: Option<usize>,
    pub(super) aligned_events: usize,
    pub(super) off_grid_events: usize,
    pub(super) first_off_grid_ms: Option<u64>,
    pub(super) first_empty_grid_ms: Option<u64>,
    pub(super) expected_events: (),
    pub(super) publication_time_verified: bool,
    pub(super) last_bar_has_event: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FundingObservations {
    pub(super) observed_events: usize,
    pub(super) first_event_ms: Option<u64>,
    pub(super) last_event_ms: Option<u64>,
    pub(super) rate_basis: FundingRateBasis,
    pub(super) publication_time_verified: bool,
    pub(super) expected_events: (),
}

impl FundingObservations {
    pub(super) fn new(events: &[(u64, f64)]) -> Self {
        Self {
            observed_events: events.len(),
            first_event_ms: events.first().map(|(time, _)| *time),
            last_event_ms: events.last().map(|(time, _)| *time),
            rate_basis: FundingRateBasis::RealizedSettlementRate,
            publication_time_verified: false,
            expected_events: (),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", deny_unknown_fields)]
pub(super) enum SourceCapture {
    #[serde(rename = "okx/closed_candles")]
    Candles {
        capture_hash: ArtifactId,
        observed_points: usize,
        availability: ClosedBarAvailability,
        #[serde(skip_serializing_if = "Option::is_none")]
        evidence_artifact: Option<ArtifactId>,
    },
    #[serde(rename = "okx/open_interest")]
    OpenInterest {
        capture_hash: ArtifactId,
        requested_start_ms: u64,
        requested_end_ms: u64,
        timeframe_ms: u64,
        observed_points: usize,
        first_event_ms: Option<u64>,
        last_event_ms: Option<u64>,
        publication_time_verified: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        evidence_artifact: Option<ArtifactId>,
    },
    #[serde(rename = "okx/funding-rate-history")]
    FundingRate {
        capture_hash: ArtifactId,
        requested_start_ms: u64,
        requested_end_ms: u64,
        timeframe_ms: u64,
        observed_events: usize,
        first_event_ms: Option<u64>,
        last_event_ms: Option<u64>,
        rate_basis: FundingRateBasis,
        publication_time_verified: bool,
        expected_events: (),
        #[serde(skip_serializing_if = "Option::is_none")]
        evidence_artifact: Option<ArtifactId>,
    },
}

impl SourceCapture {
    pub(super) fn kind(&self) -> NormalizedSourceKind {
        match self {
            Self::Candles { .. } => NormalizedSourceKind::Candles,
            Self::OpenInterest { .. } => NormalizedSourceKind::OpenInterest,
            Self::FundingRate { .. } => NormalizedSourceKind::FundingRate,
        }
    }

    pub(super) fn hash(&self) -> &ArtifactId {
        match self {
            Self::Candles { capture_hash, .. }
            | Self::OpenInterest { capture_hash, .. }
            | Self::FundingRate { capture_hash, .. } => capture_hash,
        }
    }

    pub(super) fn count(&self) -> usize {
        match self {
            Self::Candles {
                observed_points, ..
            }
            | Self::OpenInterest {
                observed_points, ..
            } => *observed_points,
            Self::FundingRate {
                observed_events, ..
            } => *observed_events,
        }
    }

    pub(super) fn artifact(&self) -> Option<&ArtifactId> {
        match self {
            Self::Candles {
                evidence_artifact, ..
            }
            | Self::OpenInterest {
                evidence_artifact, ..
            }
            | Self::FundingRate {
                evidence_artifact, ..
            } => evidence_artifact.as_ref(),
        }
    }

    pub(super) fn set_artifact(&mut self, id: Option<ArtifactId>) {
        match self {
            Self::Candles {
                evidence_artifact, ..
            }
            | Self::OpenInterest {
                evidence_artifact, ..
            }
            | Self::FundingRate {
                evidence_artifact, ..
            } => *evidence_artifact = id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MetricTimeBasis {
    FundingEventTimePublicationUnverified,
    OiEventTimePublicationUnverified,
    CurrentSnapshotUnaligned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SourceIntegrityQuality {
    PartialSourceUnavailable,
    VerifiedNormalizedSources,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StorageIo {
    pub(super) scope: StorageIoScope,
    pub(super) successful_artifact_file_reads: u64,
    pub(super) artifact_bytes_read: u64,
    pub(super) os_physical_disk_reads: (),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VerifiedSource {
    pub(super) source: NormalizedSourceKind,
    pub(super) quality: VerifiedCaptureQuality,
    pub(super) pages: usize,
    pub(super) observed_points: usize,
    pub(super) capture_hash: ArtifactId,
    pub(super) source_port_bindings_verified: bool,
    pub(super) publication_time_verified: bool,
    pub(super) verified_storage_io: StorageIo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum ReexecutionReason {
    SourceUnavailable,
    UnpersistedTickerSnapshot,
    UnpersistedCorrelationPeer,
    UnpersistedSourceInput,
    ReexecutionObservationBudgetExceeded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "quality", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum MetricReexecution {
    NotVerified {
        schema: MetricProofSchema,
        reason: ReexecutionReason,
        max_observations: u64,
    },
    VerifiedReexecution {
        schema: MetricProofSchema,
        semantic_row_hash: ArtifactId,
        observations_rehydrated: u64,
        max_observations: u64,
        input: ReplayInputKind,
        excluded_unclosed_count: ExcludedBarBasis,
        historical_publication_time_verified: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SourceIntegrity {
    pub(super) schema: SourceIntegritySchema,
    pub(super) quality: SourceIntegrityQuality,
    pub(super) verified_sources: Vec<VerifiedSource>,
    pub(super) unavailable_sources: Vec<NormalizedSourceKind>,
    pub(super) source_port_bindings_verified: bool,
    pub(super) replay_metric_reexecution_verified: bool,
    pub(super) historical_publication_time_verified: bool,
    pub(super) proof: SourceProofKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) metric_reexecution: Option<MetricReexecution>,
}

impl SourceIntegrity {
    pub(super) fn with_reexecution(mut self, proof: MetricReexecution) -> Self {
        self.replay_metric_reexecution_verified =
            matches!(&proof, MetricReexecution::VerifiedReexecution { .. });
        self.metric_reexecution = Some(proof);
        self
    }
}

/// A bounded diagnostic code, optionally tied to a result projection.
/// The compact string encoding is only the public/archive boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(super) enum MarketGap {
    CandleRangeIncompleteOrGapped,
    CandleInteriorGap,
    OiSourceUnavailable,
    OiRangeIncompleteOrGapped,
    OiPublicationTimeUnverified,
    FundingPublicationTimeUnverified,
    FundingSourceUnavailable,
    SpreadCurrentSnapshotNotHistorical,
    FundingRealizedRateUnavailable,
    FundingRealizedRateInvalid,
    FundingConflictingEventTimestamp,
    CandleRangeUnavailable,
    CandleRangeIncomplete,
    CandleSourcePageConflict,
    NonfiniteSource,
    SourceInvalid,
    SourceUnavailable,
    LiveSourceDeadline,
    ResearchPublicTransportFailed,
    ResearchPublicHttpFailed,
    ResearchPublicBodyTooLarge,
    CacheMemoryLimit,
    ResearchMemoryLimit,
    UnclassifiedResearchError,
    MissingInputOrMinimumSamples(String),
    CausalAvailabilityUnverified(String),
    OutcomeUnconfirmed(String),
}

impl MarketGap {
    pub(super) fn source_failure(error: &str) -> Self {
        let safe = jobs::job_diagnostics::safe_reason(error);
        match Self::try_from(safe.to_owned()) {
            Ok(gap) if gap.field().is_none() => gap,
            _ => Self::UnclassifiedResearchError,
        }
    }

    fn field(&self) -> Option<&str> {
        match self {
            Self::MissingInputOrMinimumSamples(field)
            | Self::CausalAvailabilityUnverified(field)
            | Self::OutcomeUnconfirmed(field) => Some(field),
            _ => None,
        }
    }
}

impl TryFrom<String> for MarketGap {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if let Some((code, field)) = value.split_once(':') {
            if field.is_empty() || field.contains(':') {
                return Err("INVALID_MARKET_GAP_FIELD");
            }
            return match code {
                "MISSING_INPUT_OR_MINIMUM_SAMPLES" => {
                    Ok(Self::MissingInputOrMinimumSamples(field.to_owned()))
                }
                "CAUSAL_AVAILABILITY_UNVERIFIED" => {
                    Ok(Self::CausalAvailabilityUnverified(field.to_owned()))
                }
                "OUTCOME_UNCONFIRMED" => Ok(Self::OutcomeUnconfirmed(field.to_owned())),
                _ => Err("INVALID_MARKET_GAP_CODE"),
            };
        }
        match value.as_str() {
            "CANDLE_RANGE_INCOMPLETE_OR_GAPPED" => Ok(Self::CandleRangeIncompleteOrGapped),
            "CANDLE_INTERIOR_GAP" => Ok(Self::CandleInteriorGap),
            "OI_SOURCE_UNAVAILABLE" => Ok(Self::OiSourceUnavailable),
            "OI_RANGE_INCOMPLETE_OR_GAPPED" => Ok(Self::OiRangeIncompleteOrGapped),
            "OI_PUBLICATION_TIME_UNVERIFIED" => Ok(Self::OiPublicationTimeUnverified),
            "FUNDING_PUBLICATION_TIME_UNVERIFIED" => Ok(Self::FundingPublicationTimeUnverified),
            "FUNDING_SOURCE_UNAVAILABLE" => Ok(Self::FundingSourceUnavailable),
            "SPREAD_CURRENT_SNAPSHOT_NOT_HISTORICAL" => {
                Ok(Self::SpreadCurrentSnapshotNotHistorical)
            }
            "FUNDING_REALIZED_RATE_UNAVAILABLE" => Ok(Self::FundingRealizedRateUnavailable),
            "FUNDING_REALIZED_RATE_INVALID" => Ok(Self::FundingRealizedRateInvalid),
            "FUNDING_CONFLICTING_EVENT_TIMESTAMP" => Ok(Self::FundingConflictingEventTimestamp),
            "CANDLE_RANGE_UNAVAILABLE" => Ok(Self::CandleRangeUnavailable),
            "CANDLE_RANGE_INCOMPLETE" => Ok(Self::CandleRangeIncomplete),
            "CANDLE_SOURCE_PAGE_CONFLICT" => Ok(Self::CandleSourcePageConflict),
            "NONFINITE_SOURCE" => Ok(Self::NonfiniteSource),
            "SOURCE_INVALID" => Ok(Self::SourceInvalid),
            "SOURCE_UNAVAILABLE" => Ok(Self::SourceUnavailable),
            "LIVE_SOURCE_DEADLINE" => Ok(Self::LiveSourceDeadline),
            "RESEARCH_PUBLIC_TRANSPORT_FAILED" => Ok(Self::ResearchPublicTransportFailed),
            "RESEARCH_PUBLIC_HTTP_FAILED" => Ok(Self::ResearchPublicHttpFailed),
            "RESEARCH_PUBLIC_BODY_TOO_LARGE" => Ok(Self::ResearchPublicBodyTooLarge),
            "CACHE_MEMORY_LIMIT" => Ok(Self::CacheMemoryLimit),
            "RESEARCH_MEMORY_LIMIT" => Ok(Self::ResearchMemoryLimit),
            "UNCLASSIFIED_RESEARCH_ERROR" => Ok(Self::UnclassifiedResearchError),
            _ => Err("INVALID_MARKET_GAP_CODE"),
        }
    }
}

impl From<MarketGap> for String {
    fn from(gap: MarketGap) -> Self {
        match gap {
            MarketGap::CandleRangeIncompleteOrGapped => "CANDLE_RANGE_INCOMPLETE_OR_GAPPED".into(),
            MarketGap::CandleInteriorGap => "CANDLE_INTERIOR_GAP".into(),
            MarketGap::OiSourceUnavailable => "OI_SOURCE_UNAVAILABLE".into(),
            MarketGap::OiRangeIncompleteOrGapped => "OI_RANGE_INCOMPLETE_OR_GAPPED".into(),
            MarketGap::OiPublicationTimeUnverified => "OI_PUBLICATION_TIME_UNVERIFIED".into(),
            MarketGap::FundingPublicationTimeUnverified => {
                "FUNDING_PUBLICATION_TIME_UNVERIFIED".into()
            }
            MarketGap::FundingSourceUnavailable => "FUNDING_SOURCE_UNAVAILABLE".into(),
            MarketGap::SpreadCurrentSnapshotNotHistorical => {
                "SPREAD_CURRENT_SNAPSHOT_NOT_HISTORICAL".into()
            }
            MarketGap::FundingRealizedRateUnavailable => "FUNDING_REALIZED_RATE_UNAVAILABLE".into(),
            MarketGap::FundingRealizedRateInvalid => "FUNDING_REALIZED_RATE_INVALID".into(),
            MarketGap::FundingConflictingEventTimestamp => {
                "FUNDING_CONFLICTING_EVENT_TIMESTAMP".into()
            }
            MarketGap::CandleRangeUnavailable => "CANDLE_RANGE_UNAVAILABLE".into(),
            MarketGap::CandleRangeIncomplete => "CANDLE_RANGE_INCOMPLETE".into(),
            MarketGap::CandleSourcePageConflict => "CANDLE_SOURCE_PAGE_CONFLICT".into(),
            MarketGap::NonfiniteSource => "NONFINITE_SOURCE".into(),
            MarketGap::SourceInvalid => "SOURCE_INVALID".into(),
            MarketGap::SourceUnavailable => "SOURCE_UNAVAILABLE".into(),
            MarketGap::LiveSourceDeadline => "LIVE_SOURCE_DEADLINE".into(),
            MarketGap::ResearchPublicTransportFailed => "RESEARCH_PUBLIC_TRANSPORT_FAILED".into(),
            MarketGap::ResearchPublicHttpFailed => "RESEARCH_PUBLIC_HTTP_FAILED".into(),
            MarketGap::ResearchPublicBodyTooLarge => "RESEARCH_PUBLIC_BODY_TOO_LARGE".into(),
            MarketGap::CacheMemoryLimit => "CACHE_MEMORY_LIMIT".into(),
            MarketGap::ResearchMemoryLimit => "RESEARCH_MEMORY_LIMIT".into(),
            MarketGap::UnclassifiedResearchError => "UNCLASSIFIED_RESEARCH_ERROR".into(),
            MarketGap::MissingInputOrMinimumSamples(field) => {
                format!("MISSING_INPUT_OR_MINIMUM_SAMPLES:{field}")
            }
            MarketGap::CausalAvailabilityUnverified(field) => {
                format!("CAUSAL_AVAILABILITY_UNVERIFIED:{field}")
            }
            MarketGap::OutcomeUnconfirmed(field) => format!("OUTCOME_UNCONFIRMED:{field}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::analytics) struct MarketRow {
    pub(super) instrument: String,
    pub(super) metrics: BTreeMap<String, Option<MarketMetric>>,
    pub(super) units: BTreeMap<String, MarketUnit>,
    pub(super) parameters: MarketParameters,
    pub(super) source_start_ms: Option<u64>,
    pub(super) source_end_ms: Option<u64>,
    pub(super) unclosed_candles_excluded: Option<usize>,
    pub(super) candle_coverage: Option<okx_analysis::time_series::BarCoverage>,
    pub(super) quality: MarketQuality,
    pub(super) gaps: Vec<MarketGap>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) composition_quality: Option<BTreeMap<String, CompositionQuality>>,
    #[serde(
        default,
        deserialize_with = "present_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) oi_coverage: Option<Option<okx_analysis::time_series::BarCoverage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) source_captures: Option<BTreeMap<NormalizedSourceKind, Option<SourceCapture>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) source_alignment: Option<SourceAlignment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) funding_event_alignment: Option<FundingEventAlignment>,
    #[serde(
        default,
        deserialize_with = "present_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) funding_observations: Option<Option<FundingObservations>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) metric_time_basis: BTreeMap<String, MetricTimeBasis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) source_integrity: Option<SourceIntegrity>,
    #[serde(skip)]
    pub(super) evidence_source_index: Option<usize>,
}

impl MarketRow {
    pub(in crate::analytics) fn validate(&self) -> Result<(), String> {
        use okx_analysis::query_plan::Unit;
        let invalid = || "MARKET_ARTIFACT_INVALID".to_owned();
        if (self.quality == MarketQuality::Complete) != self.gaps.is_empty()
            || self.gaps.iter().any(|gap| {
                gap.field()
                    .is_some_and(|field| !self.metrics.contains_key(field))
            })
            || self.metrics.len() != self.units.len()
            || self.metrics.iter().any(|(name, metric)| {
                let Some(unit) = self.units.get(name) else {
                    return true;
                };
                let boolean = matches!(unit, MarketUnit::Shared(Unit::Boolean | Unit::Event));
                match metric {
                    Some(MarketMetric::Number(value)) => boolean || !value.is_finite(),
                    Some(MarketMetric::Boolean(_)) => !boolean,
                    None => false,
                }
            })
        {
            return Err(invalid());
        }
        if self.source_alignment.as_ref().is_some_and(|alignment| {
            alignment.join_semantics != JoinSemantics::ClosedBarTimestamp
                || alignment.oi_publication_time_verified
        }) || self
            .funding_event_alignment
            .as_ref()
            .is_some_and(|alignment| {
                alignment.join_semantics != JoinSemantics::EventTimestamp
                    || alignment.publication_time_verified
            })
            || self
                .funding_observations
                .as_ref()
                .is_some_and(|observations| {
                    observations
                        .as_ref()
                        .is_some_and(|value| value.publication_time_verified)
                })
        {
            return Err(invalid());
        }
        let Some(integrity) = &self.source_integrity else {
            if self.composition_quality.is_some() || self.source_captures.is_some() {
                return Err(invalid());
            }
            return Ok(());
        };
        let mut sources = BTreeSet::new();
        let mut observations = 0u64;
        for source in &integrity.verified_sources {
            let capture = self.capture(source.source).ok_or_else(invalid)?;
            if !sources.insert(source.source)
                || capture.kind() != source.source
                || capture.artifact().is_none()
                || capture.hash() != &source.capture_hash
                || capture.count() != source.observed_points
                || !source.source_port_bindings_verified
                || source.publication_time_verified
                || source.pages
                    != source
                        .observed_points
                        .div_ceil(MARKET_SOURCE_EVIDENCE_CHUNK)
                || source.verified_storage_io.successful_artifact_file_reads
                    != (source.pages as u64).saturating_add(1)
                || source.verified_storage_io.artifact_bytes_read == 0
            {
                return Err(invalid());
            }
            observations = observations
                .checked_add(source.observed_points as u64)
                .ok_or_else(invalid)?;
        }
        for kind in &integrity.unavailable_sources {
            if !sources.insert(*kind) || self.capture(*kind).is_some() {
                return Err(invalid());
            }
        }
        // A null placeholder for an unrequested source is not evidence.
        if self.source_captures.as_ref().is_some_and(|captures| {
            captures
                .iter()
                .any(|(kind, capture)| capture.is_some() && !sources.contains(kind))
        }) {
            return Err(invalid());
        }
        let quality = if !integrity.unavailable_sources.is_empty() {
            SourceIntegrityQuality::PartialSourceUnavailable
        } else {
            SourceIntegrityQuality::VerifiedNormalizedSources
        };
        if integrity.quality != quality
            || !integrity.source_port_bindings_verified
            || integrity.historical_publication_time_verified
        {
            return Err(invalid());
        }
        match &integrity.metric_reexecution {
            Some(MetricReexecution::VerifiedReexecution {
                semantic_row_hash,
                observations_rehydrated,
                max_observations,
                historical_publication_time_verified,
                ..
            }) => {
                if !integrity.replay_metric_reexecution_verified
                    || quality != SourceIntegrityQuality::VerifiedNormalizedSources
                    || *historical_publication_time_verified
                    || *observations_rehydrated != observations
                    || *max_observations != replay_proof::MAX_REEXECUTION_OBSERVATIONS
                    || observations > *max_observations
                    || semantic_row_hash
                        != &replay_proof::semantic_row_hash(&self.clone().semantic_row())?
                {
                    return Err(invalid());
                }
            }
            Some(MetricReexecution::NotVerified {
                max_observations, ..
            }) => {
                if integrity.replay_metric_reexecution_verified
                    || *max_observations != replay_proof::MAX_REEXECUTION_OBSERVATIONS
                {
                    return Err(invalid());
                }
            }
            None => return Err(invalid()),
        }
        Ok(())
    }

    pub(super) fn validate_for_sources(
        &self,
        sources: &[okx_analysis::query_plan::Source],
    ) -> Result<(), String> {
        use okx_analysis::query_plan::Source;
        self.validate()?;
        let Some(integrity) = &self.source_integrity else {
            return Ok(());
        };
        let expected = sources
            .iter()
            .filter_map(|source| match source {
                Source::Candles => Some(NormalizedSourceKind::Candles),
                Source::OpenInterest => Some(NormalizedSourceKind::OpenInterest),
                Source::Funding => Some(NormalizedSourceKind::FundingRate),
                Source::Ticker | Source::Request => None,
            })
            .collect::<BTreeSet<_>>();
        let recorded = integrity
            .verified_sources
            .iter()
            .map(|source| source.source)
            .chain(integrity.unavailable_sources.iter().copied())
            .collect::<BTreeSet<_>>();
        if expected != recorded
            || (sources.contains(&Source::Ticker) && integrity.replay_metric_reexecution_verified)
        {
            return Err("MARKET_ARTIFACT_INVALID".into());
        }
        Ok(())
    }

    pub(super) fn metric(&self, name: &str) -> Option<f64> {
        match self.metrics.get(name).copied().flatten() {
            Some(MarketMetric::Number(value)) => Some(value),
            _ => None,
        }
    }

    pub(super) fn capture(&self, kind: NormalizedSourceKind) -> Option<&SourceCapture> {
        self.source_captures.as_ref()?.get(&kind)?.as_ref()
    }

    pub(super) fn semantic_row(mut self) -> Self {
        self.source_integrity = None;
        self.evidence_source_index = None;
        if let Some(captures) = &mut self.source_captures {
            for capture in captures.values_mut().flatten() {
                capture.set_artifact(None);
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CorrelationSourceState {
    ValidClosedReturnSeries,
    SourceUnavailable,
    InvalidOrGappedClosedCandles,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CorrelationSourceCoverage {
    pub(super) instrument: String,
    pub(super) source_state: CorrelationSourceState,
    pub(super) return_observations: usize,
    pub(super) usable_at_cutoff: usize,
    pub(super) not_available_at_cutoff: usize,
    pub(super) nonfinite_observations: usize,
    pub(super) first_return_event_ms: Option<u64>,
    pub(super) last_return_event_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum CorrelationReason {
    Available,
    InsufficientCommonPairs,
    ZeroVarianceOrNonfiniteCorrelation,
    SourceSeriesUnavailableOrGapped,
    AlignmentDuplicateOrUnorderedTime,
    AlignmentInvalidAvailability,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum PairDiagnostic {
    Aligned {
        left_index: usize,
        right_index: usize,
        matched: usize,
        left_unmatched: usize,
        right_unmatched: usize,
        #[serde(deserialize_with = "required_nullable")]
        first_unmatched_ms: Option<u64>,
        left_unavailable_at_cutoff: usize,
        right_unavailable_at_cutoff: usize,
        #[serde(deserialize_with = "required_nullable")]
        first_unavailable_ms: Option<u64>,
        reason: CorrelationReason,
    },
    Unavailable {
        left_index: usize,
        right_index: usize,
        matched: usize,
        reason: CorrelationReason,
    },
}

impl PairDiagnostic {
    fn indices(&self) -> (usize, usize) {
        match self {
            Self::Aligned {
                left_index,
                right_index,
                ..
            }
            | Self::Unavailable {
                left_index,
                right_index,
                ..
            } => (*left_index, *right_index),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::analytics) struct CorrelationMatrix {
    pub(super) basis: CorrelationBasis,
    pub(super) instruments: Vec<String>,
    pub(super) values: Vec<Vec<Option<f64>>>,
    pub(super) sample_counts: Vec<Vec<usize>>,
    pub(super) usable_samples: Vec<Option<usize>>,
    pub(super) source_coverage: Vec<CorrelationSourceCoverage>,
    pub(super) pair_diagnostics: Vec<PairDiagnostic>,
    pub(super) join_semantics: JoinSemantics,
    pub(super) availability_rule: CorrelationAvailability,
    pub(super) decision_cutoff_ms: u64,
    pub(super) quality: MarketQuality,
}

impl CorrelationMatrix {
    pub(super) fn valid(&self) -> bool {
        let n = self.instruments.len();
        (1..=8).contains(&n)
            && self.join_semantics == JoinSemantics::EventTime
            && self.values.len() == n
            && self.sample_counts.len() == n
            && self.usable_samples.len() == n
            && self.source_coverage.len() == n
            && self.pair_diagnostics.len() == n * (n - 1) / 2
            && self.values.iter().all(|row| {
                row.len() == n
                    && row
                        .iter()
                        .flatten()
                        .all(|v| v.is_finite() && v.abs() <= 1.0 + 1e-12)
            })
            && self.sample_counts.iter().all(|row| row.len() == n)
            && self
                .source_coverage
                .iter()
                .zip(&self.instruments)
                .all(|(s, i)| &s.instrument == i)
            && self
                .pair_diagnostics
                .iter()
                .map(PairDiagnostic::indices)
                .eq((0..n).flat_map(|left| ((left + 1)..n).map(move |right| (left, right))))
            && self.coverage_consistent()
            && self.pairs_consistent()
            && (self.quality == MarketQuality::Complete)
                == self.values.iter().flatten().all(Option::is_some)
    }

    fn coverage_consistent(&self) -> bool {
        self.source_coverage.iter().enumerate().all(|(i, source)| {
            let count = self.sample_counts[i][i];
            let diagonal = self.values[i][i];
            let usable = self.usable_samples[i];
            match source.source_state {
                CorrelationSourceState::ValidClosedReturnSeries => {
                    usable == Some(count)
                        && count == source.usable_at_cutoff
                        && source
                            .usable_at_cutoff
                            .checked_add(source.not_available_at_cutoff)
                            .and_then(|n| n.checked_add(source.nonfinite_observations))
                            == Some(source.return_observations)
                        && source.return_observations > 0
                        && matches!(
                            (source.first_return_event_ms, source.last_return_event_ms),
                            (Some(first), Some(last)) if first <= last
                        )
                        && diagonal.is_none_or(|value| count >= 30 && (value - 1.0).abs() <= 1e-12)
                }
                CorrelationSourceState::SourceUnavailable
                | CorrelationSourceState::InvalidOrGappedClosedCandles => {
                    usable.is_none()
                        && count == 0
                        && diagonal.is_none()
                        && source.return_observations == 0
                        && source.usable_at_cutoff == 0
                        && source.not_available_at_cutoff == 0
                        && source.nonfinite_observations == 0
                        && source.first_return_event_ms.is_none()
                        && source.last_return_event_ms.is_none()
                }
            }
        })
    }

    fn pairs_consistent(&self) -> bool {
        self.pair_diagnostics.iter().all(|diagnostic| {
            let (left, right) = diagnostic.indices();
            let count = self.sample_counts[left][right];
            let value = self.values[left][right];
            let symmetric = match (value, self.values[right][left]) {
                (Some(a), Some(b)) => (a - b).abs() <= 1e-12,
                (None, None) => true,
                _ => false,
            };
            if !symmetric || count != self.sample_counts[right][left] {
                return false;
            }
            match diagnostic {
                PairDiagnostic::Aligned {
                    matched,
                    left_unmatched,
                    right_unmatched,
                    first_unmatched_ms,
                    left_unavailable_at_cutoff,
                    right_unavailable_at_cutoff,
                    first_unavailable_ms,
                    reason,
                    ..
                } => {
                    let a = &self.source_coverage[left];
                    let b = &self.source_coverage[right];
                    *matched == count
                        && count.checked_add(*left_unmatched) == self.usable_samples[left]
                        && count.checked_add(*right_unmatched) == self.usable_samples[right]
                        && self.usable_samples[left].is_some()
                        && self.usable_samples[right].is_some()
                        && *left_unavailable_at_cutoff == a.not_available_at_cutoff
                        && *right_unavailable_at_cutoff == b.not_available_at_cutoff
                        && first_unmatched_ms.is_some()
                            == (*left_unmatched > 0 || *right_unmatched > 0)
                        && first_unavailable_ms.is_some()
                            == (*left_unavailable_at_cutoff > 0 || *right_unavailable_at_cutoff > 0)
                        && match reason {
                            CorrelationReason::Available => count >= 30 && value.is_some(),
                            CorrelationReason::InsufficientCommonPairs => {
                                count < 30 && value.is_none()
                            }
                            CorrelationReason::ZeroVarianceOrNonfiniteCorrelation => {
                                count >= 30 && value.is_none()
                            }
                            _ => false,
                        }
                }
                PairDiagnostic::Unavailable {
                    matched, reason, ..
                } => {
                    *matched == 0
                        && count == 0
                        && value.is_none()
                        && (self.usable_samples[left].is_none()
                            || self.usable_samples[right].is_none())
                        && matches!(
                            reason,
                            CorrelationReason::SourceSeriesUnavailableOrGapped
                                | CorrelationReason::AlignmentDuplicateOrUnorderedTime
                                | CorrelationReason::AlignmentInvalidAvailability
                        )
                }
            }
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(in crate::analytics) enum MarketPagesKind {
    #[serde(rename = "market_pages")]
    MarketPages,
}

pub(in crate::analytics) const MARKET_RESULT_SCHEMA: &str = "okx.market.result/v2";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum MarketArtifactSchema {
    #[serde(rename = "okx.market.result/v2")]
    V2,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::analytics) struct MarketPages {
    pub(super) schema: MarketArtifactSchema,
    pub(super) kind: MarketPagesKind,
    pub(in crate::analytics) producer: Option<crate::producer::Producer>,
    pub(in crate::analytics) row_pages: Vec<ArtifactId>,
    pub(in crate::analytics) total_rows: usize,
    pub(super) sources: Vec<okx_analysis::query_plan::Source>,
    pub(super) correlation_matrix: Option<CorrelationMatrix>,
    pub(super) source_io: crate::source_io::MarketSourceObservation,
}

impl MarketPages {
    pub(in crate::analytics) fn sources(&self) -> &[okx_analysis::query_plan::Source] {
        &self.sources
    }

    pub(in crate::analytics) fn validate_row(&self, row: &MarketRow) -> Result<(), String> {
        row.validate_for_sources(&self.sources)
    }

    pub(in crate::analytics) fn validate(&self) -> Result<(), String> {
        if self.total_rows > 512
            || self.row_pages.len() != self.total_rows.div_ceil(50)
            || self
                .correlation_matrix
                .as_ref()
                .is_some_and(|matrix| !matrix.valid())
            || !self.source_io.valid()
        {
            return Err("MARKET_ARTIFACT_INVALID".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum MarketResultKind {
    #[serde(rename = "market")]
    Market,
}

/// The universe receipt is owned by the public reference registry. Preserve
/// its exact wire representation for request identity; all Market-owned
/// fields, including the checked plan and rows, have native types.
#[derive(Clone)]
pub(super) struct MarketContext {
    pub(super) job_id: String,
    pub(super) query_plan: okx_analysis::query_plan::QueryPlan,
    pub(super) rank_request_fingerprint: Option<ArtifactId>,
    pub(super) market_request_fingerprint: ArtifactId,
    pub(super) universe_page: Option<UniversePage>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::analytics) struct MarketCompleted {
    pub(super) schema: MarketArtifactSchema,
    pub(super) kind: MarketResultKind,
    pub(super) result_artifact: ArtifactId,
    pub(super) rows: Vec<MarketRow>,
    pub(super) returned_rows: usize,
    pub(super) total_rows: usize,
    pub(super) next_cursor: Option<String>,
    pub(super) sources: Vec<okx_analysis::query_plan::Source>,
    pub(super) correlation_matrix: Option<CorrelationMatrix>,
    pub(super) source_io: crate::source_io::MarketSourceObservation,
    pub(super) job_id: String,
    pub(super) page_limit: usize,
    pub(super) query_plan: okx_analysis::query_plan::QueryPlan,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) rank_request_fingerprint: Option<ArtifactId>,
    pub(super) market_request_fingerprint: ArtifactId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) universe_page: Option<UniversePage>,
}

impl MarketCompleted {
    pub(super) fn validate(&self) -> Result<(), String> {
        for row in &self.rows {
            row.validate_for_sources(&self.sources)?;
        }
        if self.job_id.len() != 64
            || !self.job_id.bytes().all(|b| b.is_ascii_hexdigit())
            || self.total_rows > 512
            || self.rows.len() != self.returned_rows
            || self.returned_rows > self.total_rows
            || self.returned_rows > self.page_limit
            || self.page_limit > 50
            || (self.total_rows > 0 && self.page_limit == 0)
            || (self.total_rows == 0 && self.next_cursor.is_some())
            || self.next_cursor.as_ref().is_some_and(|cursor| {
                cursor.split_once(':').is_none_or(|(job, offset)| {
                    job != self.job_id
                        || offset
                            .parse::<usize>()
                            .ok()
                            .is_none_or(|offset| offset == 0 || offset >= self.total_rows)
                })
            })
            || self
                .universe_page
                .as_ref()
                .is_some_and(|page| page.validate().is_err())
            || !self.source_io.valid()
            || self
                .correlation_matrix
                .as_ref()
                .is_some_and(|matrix| !matrix.valid())
        {
            return Err("INVALID_MARKET_RESULT".into());
        }
        Ok(())
    }

    pub(super) fn update_page(&mut self, offset: usize, rows: Vec<MarketRow>) {
        self.returned_rows = rows.len();
        self.rows = rows;
        let next_offset = offset + self.returned_rows;
        self.next_cursor =
            (next_offset < self.total_rows).then(|| format!("{}:{next_offset}", self.job_id));
        if let Some(page) = self.universe_page.as_mut()
            && page.global_ranking
        {
            page.has_more = self.next_cursor.is_some();
            page.page_count = self.returned_rows;
        }
    }
}
