//! Local research IPC data only; no financial commands or credentials.
use crate::analytics::{MarketRequest, ResearchRequest};
use crate::strategy_contract::{
    CompositionDiagnostic, GraphAction, GraphPosition, GraphSignalSpec, MissingSignalPolicy,
};
pub use okx_research_domain::observation_model::{FundingHistoryEvent, HistoryCandle};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;
pub const STORAGE_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_IN_FLIGHT: usize = 32;
pub const QUEUE_CAPACITY: usize = 64;
pub const REQUEST_TIMEOUT_MS: u64 = 10_000;
/// Independent admission budgets inside the Agent and its child Worker.
/// A flood of read-only observations cannot consume the emergency STOP/CANCEL lane.
pub const CRITICAL_IN_FLIGHT: usize = 2;
pub const OBSERVATION_IN_FLIGHT: usize = 4;

macro_rules! id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);
        impl $name {
            pub fn new(value: String) -> Result<Self, &'static str> {
                if value.is_empty()
                    || value.len() > 128
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-:.".contains(&b))
                {
                    return Err("INVALID_RESEARCH_IDENTITY");
                }
                Ok(Self(value))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Self::new(String::deserialize(d)?).map_err(serde::de::Error::custom)
            }
        }
    };
}
id!(RequestId);
id!(WorkerSession);
id!(ResearchScope);
id!(JobId);
id!(InvocationId);
id!(SignalInstanceId);
id!(SignalDefinitionId);
id!(SignalDefinitionVersion);
id!(SignalInstrumentId);
/// A source digest is evidence, not a financial permission or an order ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct SignalSourceDigest(String);
impl SignalSourceDigest {
    pub fn new(value: String) -> Result<Self, &'static str> {
        if value.len() != 64
            || !value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("INVALID_SIGNAL_SOURCE_DIGEST");
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for SignalSourceDigest {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}
/// Content-addressed Research artifact identifier or canonical dataset hash.
/// The `sha256:` prefix is part of the installed artifact-store identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ResearchSha256Ref(String);
impl ResearchSha256Ref {
    pub fn new(value: String) -> Result<Self, &'static str> {
        let Some(hex) = value.strip_prefix("sha256:") else {
            return Err("INVALID_RESEARCH_SHA256_REF");
        };
        if hex.len() != 64
            || !hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("INVALID_RESEARCH_SHA256_REF");
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for ResearchSha256Ref {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}
/// Public research keys accept any nonempty UTF-8 string up to 128 bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct IdempotencyKey(String);
impl IdempotencyKey {
    pub fn new(value: String) -> Result<Self, &'static str> {
        if value.is_empty() || value.len() > 128 {
            return Err("INVALID_RESEARCH_IDENTITY");
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl<'de> Deserialize<'de> for IdempotencyKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResearchCommand {
    Research {
        request: ResearchRequest,
    },
    Market {
        request: MarketRequest,
        universe_page: Option<Value>,
        resolved_instruments: Option<Vec<String>>,
    },
    /// Legacy read-only strategy calculation; no financial authority.
    EvaluateSignal {
        request: SignalRequest,
    },
    ProposeStrategySignal {
        request: StrategySignalInput,
    },
    /// Descriptive Research graph projection; never a trade-execution command.
    EvaluateGraphSignal {
        request: GraphSignalInput,
    },
    /// Full causal historical replay over one immutable pinned Research dataset.
    /// Counterfactual diagnostics have no authority over Engine or trading.
    ReplayPinnedGraphSignal {
        request: HistoricalGraphSignalRequest,
    },
    PortfolioScenario {
        request: crate::analytics::PortfolioScenarioRequest,
    },
    Capabilities,
    Drain,
    Explain {
        job_id: JobId,
    },
    Shutdown,
}

/// Internal scheduling metadata, not a new IPC wire field or public MCP action.
/// Both endpoints derive the same lane from the existing typed command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResearchLane {
    Critical,
    Observation,
    Work,
}
impl ResearchCommand {
    pub fn lane(&self) -> ResearchLane {
        match self {
            Self::Shutdown
            | Self::Drain
            | Self::Research {
                request: ResearchRequest::Cancel { .. },
            } => ResearchLane::Critical,
            Self::Explain { .. }
            | Self::Capabilities
            | Self::Research {
                request:
                    ResearchRequest::Status { .. }
                    | ResearchRequest::List { .. }
                    | ResearchRequest::Capabilities { .. },
            } => ResearchLane::Observation,
            _ => ResearchLane::Work,
        }
    }
}

#[cfg(test)]
mod priority_lane_tests {
    use super::*;

    #[test]
    fn t11_t12_control_plane_commands_have_typed_independent_budgets() {
        assert_eq!(CRITICAL_IN_FLIGHT, 2);
        assert_eq!(OBSERVATION_IN_FLIGHT, 4);
        assert_eq!(MAX_IN_FLIGHT, 32);
        let research = |request| ResearchCommand::Research { request };
        assert_eq!(ResearchCommand::Drain.lane(), ResearchLane::Critical);
        assert_eq!(ResearchCommand::Shutdown.lane(), ResearchLane::Critical);
        assert_eq!(
            research(ResearchRequest::Cancel {
                job_id: "job".into(),
                idempotency_key: "cancel".into(),
            })
            .lane(),
            ResearchLane::Critical
        );
        assert_eq!(
            ResearchCommand::Explain {
                job_id: JobId::new("job".into()).unwrap(),
            }
            .lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            ResearchCommand::Capabilities.lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            research(ResearchRequest::Status {
                job_id: "job".into()
            })
            .lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            research(ResearchRequest::Capabilities { section: None }).lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            research(ResearchRequest::List {
                limit: 10,
                cursor: None,
            })
            .lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            research(ResearchRequest::Economics {
                cases: vec![],
                data_mode: crate::analytics::ResearchDataMode::Counterfactual,
            })
            .lane(),
            ResearchLane::Work
        );
        assert_eq!(
            research(ResearchRequest::Benchmark {
                idempotency_key: "benchmark".into(),
            })
            .lane(),
            ResearchLane::Work
        );
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostFrame {
    Hello {
        protocol: u32,
        storage: u32,
        session: WorkerSession,
        scope: ResearchScope,
    },
    Request {
        id: RequestId,
        session: WorkerSession,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invocation: Option<InvocationId>,
        command: Box<ResearchCommand>,
    },
    SourceReply {
        id: RequestId,
        session: WorkerSession,
        result: Result<PublicSourceReply, String>,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerFrame {
    Hello {
        protocol: u32,
        storage: u32,
        session: WorkerSession,
        scope: ResearchScope,
        producer_sha256: String,
    },
    Response {
        id: RequestId,
        session: WorkerSession,
        result: Result<WorkerReply, String>,
    },
    SourceRequest {
        id: RequestId,
        session: WorkerSession,
        request: PublicSourceRequest,
    },
}

/// Control outcomes are typed; product projections stay bounded JSON at the wire boundary.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum WorkerReply {
    Product(Value),
    Signal(SignalDecision),
    StrategyProposal(Option<StrategySignalProposal>),
    GraphSignal(GraphSignalOutcome),
    HistoricalGraphSignal(HistoricalGraphSignalOutcome),
    Draining(DrainStatus),
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalRequest {
    pub strategy_id: String,
    pub parameters: crate::analytics::EmaParameters,
    pub closes: Vec<ClosedPrice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedPrice {
    pub time_ms: u64,
    pub close: f64,
}

/// A bounded, immutable, closed-candle observation for Research-only graph
/// projection. Optional values are intentional: missing data is not zero, nor
/// permission to fabricate a trading target.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphClosedBar {
    pub time_ms: u64,
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub close: Option<f64>,
    pub volume: Option<f64>,
}

impl GraphClosedBar {
    fn valid(self) -> bool {
        self.time_ms > 0
            && self.time_ms <= i64::MAX as u64
            && [self.open, self.high, self.low, self.close]
                .into_iter()
                .flatten()
                .all(|value| value.is_finite() && value > 0.0)
            && self.high.is_none_or(|high| {
                self.low.is_none_or(|low| high >= low)
                    && self.open.is_none_or(|open| high >= open)
                    && self.close.is_none_or(|close| high >= close)
            })
            && self.low.is_none_or(|low| {
                self.open.is_none_or(|open| low <= open)
                    && self.close.is_none_or(|close| low <= close)
            })
            && self
                .volume
                .is_none_or(|value| value.is_finite() && value >= 0.0)
    }
}

/// The request and its projections remain entirely owned by Research. This
/// type deliberately has no account, portfolio, risk or order identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphSignalInput {
    pub schema: String,
    pub strategy_id: SignalDefinitionId,
    pub strategy_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    /// Time at which the last candle was known to be finalized.
    pub available_at_ms: u64,
    pub spec: GraphSignalSpec,
    pub bars: Vec<GraphClosedBar>,
}

impl GraphSignalInput {
    pub const SCHEMA: &'static str = "okx.research.graph-signal-input/v1";
    pub const MAX_CLOSED_BARS: usize = 10_000;
    pub const MAX_TIMEFRAME_MS: u64 = 31 * 24 * 60 * 60 * 1_000;

    /// Checks the causal public data envelope; semantic graph compilation is
    /// independently owned by Research and never delegated to Engine.
    pub fn valid_at(&self, now_ms: u64) -> bool {
        self.schema == Self::SCHEMA
            && (1_000..=Self::MAX_TIMEFRAME_MS).contains(&self.timeframe_ms)
            && (1..=Self::MAX_CLOSED_BARS).contains(&self.bars.len())
            && self.available_at_ms <= now_ms
            && self.bars.iter().copied().all(GraphClosedBar::valid)
            && self
                .bars
                .windows(2)
                .all(|pair| pair[0].time_ms < pair[1].time_ms)
            // This is historical Research, not the Engine trade-admission
            // boundary: an old immutable data snapshot is legitimate replay.
            && self
                .bars
                .last()
                .is_some_and(|last| last.time_ms < self.available_at_ms)
            && self.spec.valid_structure()
    }

    /// A versioned, byte-exact Research source fingerprint preimage. This
    /// avoids JSON float formatting differences: each present f64 is hashed as
    /// its IEEE-754 bit pattern in little-endian order. `None` is tagged and
    /// never conflated with 0.0. SHA-256 is applied by the Research producer.
    pub fn source_preimage(&self) -> Result<Vec<u8>, &'static str> {
        if self.schema != Self::SCHEMA {
            return Err("INVALID_GRAPH_SOURCE");
        }
        graph_source_preimage(&self.instrument, self.timeframe_ms, &self.bars)
    }
}

/// Byte-for-byte identical graph-source fingerprint input without requiring
/// a fabricated live availability timestamp for historical pinned candles.
/// Research owns the SHA-256 hashing of this canonical byte sequence.
pub fn graph_source_preimage(
    instrument: &SignalInstrumentId,
    timeframe_ms: u64,
    bars: &[GraphClosedBar],
) -> Result<Vec<u8>, &'static str> {
    if !(1_000..=GraphSignalInput::MAX_TIMEFRAME_MS).contains(&timeframe_ms)
        || !(1..=GraphSignalInput::MAX_CLOSED_BARS).contains(&bars.len())
        || !bars.iter().copied().all(GraphClosedBar::valid)
        || !bars
            .windows(2)
            .all(|pair| pair[0].time_ms < pair[1].time_ms)
    {
        return Err("INVALID_GRAPH_SOURCE");
    }
    let mut bytes = Vec::with_capacity(96 * bars.len() + 128);
    bytes.extend_from_slice(b"okx.research.graph-source/v1\0");
    let instrument = instrument.as_str().as_bytes();
    bytes.extend_from_slice(&(instrument.len() as u16).to_le_bytes());
    bytes.extend_from_slice(instrument);
    bytes.extend_from_slice(&timeframe_ms.to_le_bytes());
    bytes.extend_from_slice(&(bars.len() as u32).to_le_bytes());
    for bar in bars {
        bytes.extend_from_slice(&bar.time_ms.to_le_bytes());
        for value in [bar.open, bar.high, bar.low, bar.close, bar.volume] {
            match value {
                Some(number) => {
                    bytes.push(1);
                    bytes.extend_from_slice(&number.to_bits().to_le_bytes());
                }
                None => bytes.push(0),
            }
        }
    }
    Ok(bytes)
}

/// Research-generated descriptive evidence, never authority to trade. SHA
/// values bind the immutable graph recipe and exact source preimage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphSignalProposal {
    pub schema: String,
    pub strategy_id: SignalDefinitionId,
    pub strategy_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    pub graph_sha256: SignalSourceDigest,
    pub source_sha256: SignalSourceDigest,
    pub last_closed_ms: u64,
    pub available_at_ms: u64,
    pub produced_at_ms: u64,
    pub observed_bars: u32,
    /// False when the declared missing-signal policy supplied Hold or Flat;
    /// that policy action must never impersonate a known Boolean observation.
    pub signal_known: bool,
    pub action: GraphAction,
}

impl GraphSignalProposal {
    pub const SCHEMA: &'static str = "okx.research.graph-proposal/v1";

    /// Bind the typed descriptive result to its request; the actual graph and
    /// byte SHA-256 comparison is performed in the independent Research tests.
    pub fn matches_input(&self, input: &GraphSignalInput) -> bool {
        self.schema == Self::SCHEMA
            && input.schema == GraphSignalInput::SCHEMA
            && self.strategy_id == input.strategy_id
            && self.strategy_version == input.strategy_version
            && self.instrument == input.instrument
            && self.timeframe_ms == input.timeframe_ms
            && self.last_closed_ms == input.bars.last().map_or(0, |bar| bar.time_ms)
            && self.available_at_ms == input.available_at_ms
            && self.produced_at_ms >= self.available_at_ms
            && self.observed_bars as usize == input.bars.len()
    }
}

/// Stable bounded reason codes are diagnostic, never financial approvals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphSignalReason {
    InsufficientWarmup,
    SourceUnavailable,
    ResourceBusy,
    InvalidInput,
    InvalidGraph,
    EvaluationFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphSignalDiagnostic {
    pub reason: GraphSignalReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_diagnostic: Option<CompositionDiagnostic>,
}

/// A missing/unknown projection cannot be mistaken for Flat or success.
/// Engine is intentionally absent from this Research-only result contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum GraphSignalOutcome {
    Proposal(GraphSignalProposal),
    Unknown(GraphSignalDiagnostic),
    Error(GraphSignalDiagnostic),
}

/// Acquisition and observation clocks belong to the verified Research source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapturedGraphSignalRequest {
    pub schema: String,
    pub strategy_id: SignalDefinitionId,
    pub strategy_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    pub limit: u16,
    pub spec: GraphSignalSpec,
}

impl CapturedGraphSignalRequest {
    pub const SCHEMA: &'static str = "okx.research.captured-graph-signal-request/v1";
    pub const MAX_CLOSED_BARS: u16 = 1_000;
    pub const SINGLE_PAGE_MAX_CLOSED_BARS: u16 = 100;
    pub const TIMEFRAMES_MS: [u64; 8] = [
        60_000, 180_000, 300_000, 900_000, 1_800_000, 3_600_000, 14_400_000, 86_400_000,
    ];

    pub fn validate_structure(&self) -> Result<(), String> {
        if self.schema != Self::SCHEMA
            || !(1..=Self::MAX_CLOSED_BARS).contains(&self.limit)
            || !Self::TIMEFRAMES_MS.contains(&self.timeframe_ms)
            || !valid_public_source_symbol(self.instrument.as_str())
        {
            return Err("INVALID_CAPTURED_GRAPH_SIGNAL_INPUT".into());
        }
        self.spec.validate_structure()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapturedGraphSourceKind {
    VerifiedResearchCapture,
}

/// Binds the projection to the normalized closed rows independently verified
/// from Research's public GET capture. The availability clock measures that
/// capture and carries no evidence of when the venue first published a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapturedGraphSignalEvidence {
    pub schema: String,
    pub source_kind: CapturedGraphSourceKind,
    pub proposal: GraphSignalProposal,
}

impl CapturedGraphSignalEvidence {
    pub const SCHEMA: &'static str = "okx.research.captured-graph-signal-evidence/v1";

    /// The Research producer supplies the digest of the canonical typed graph
    /// and the request interval measured by its observation clock.
    pub fn matches_request(
        &self,
        request: &CapturedGraphSignalRequest,
        graph_sha256: &SignalSourceDigest,
        admitted_at_ms: u64,
        now_ms: u64,
    ) -> bool {
        let proposal = &self.proposal;
        let observed_bars = u64::from(proposal.observed_bars);
        let limit = u64::from(request.limit);
        self.schema == Self::SCHEMA
            && self.source_kind == CapturedGraphSourceKind::VerifiedResearchCapture
            && proposal.schema == GraphSignalProposal::SCHEMA
            && request.validate_structure().is_ok()
            && proposal.strategy_id == request.strategy_id
            && proposal.strategy_version == request.strategy_version
            && proposal.instrument == request.instrument
            && proposal.timeframe_ms == request.timeframe_ms
            && &proposal.graph_sha256 == graph_sha256
            && (1..=limit).contains(&observed_bars)
            // A single native page may have fewer confirmed rows. The
            // multi-page path only admits a complete last-N closed window.
            && (request.limit <= CapturedGraphSignalRequest::SINGLE_PAGE_MAX_CLOSED_BARS
                || observed_bars == limit)
            && (1..=i64::MAX as u64).contains(&proposal.last_closed_ms)
            && (observed_bars - 1) * request.timeframe_ms < proposal.last_closed_ms
            // The common projection's last_closed_ms is the open clock of
            // its last confirmed candle. That candle had to finish first.
            && proposal.last_closed_ms + request.timeframe_ms <= proposal.available_at_ms
            && admitted_at_ms <= proposal.available_at_ms
            && proposal.available_at_ms <= proposal.produced_at_ms
            && proposal.produced_at_ms <= now_ms
            && self.matches_action(&request.spec)
    }

    fn matches_action(&self, spec: &GraphSignalSpec) -> bool {
        if self.proposal.signal_known {
            return match self.proposal.action {
                GraphAction::SetTarget(position) => {
                    [spec.target_if_true, spec.target_if_false].contains(&i8::from(position))
                }
                GraphAction::Hold => false,
            };
        }
        self.proposal.action
            == match spec.missing {
                MissingSignalPolicy::Hold => GraphAction::Hold,
                MissingSignalPolicy::Flat => GraphAction::SetTarget(GraphPosition::Flat),
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum CapturedGraphSignalOutcome {
    Proposal(Box<CapturedGraphSignalEvidence>),
    Unknown(GraphSignalDiagnostic),
    Error(GraphSignalDiagnostic),
}

/// A bounded historical Research-only replay, not a live graph proposal. The
/// exact artifact and range pin all input bars; no caller-provided cutoff can
/// turn this into a look-ahead or live decision endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalGraphSignalRequest {
    pub schema: String,
    pub strategy_id: SignalDefinitionId,
    pub strategy_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub dataset_artifact_id: ResearchSha256Ref,
    pub spec: GraphSignalSpec,
}
impl HistoricalGraphSignalRequest {
    pub const SCHEMA: &'static str = "okx.research.historical-graph-replay-input/v1";
    pub const MAX_BARS: u64 = 10_000;

    /// Verifies the bounded immutable input envelope; Research separately
    /// validates the artifact manifest, source geometry and graph semantics.
    pub fn valid(&self) -> bool {
        self.schema == Self::SCHEMA
            && matches!(
                self.timeframe_ms,
                60_000
                    | 180_000
                    | 300_000
                    | 900_000
                    | 1_800_000
                    | 3_600_000
                    | 14_400_000
                    | 86_400_000
            )
            && self.start_ms < self.end_ms
            && self.end_ms <= i64::MAX as u64
            // The pinned manifest's typed bar_count gate reports BarsLimit
            // BEFORE collecting pages; reject neither sparse nor >10k spans
            // here, so its distinct diagnostic remains externally visible.
            && self.spec.valid_structure()
    }
}

/// This replay makes no claim that an historical candle was published by its
/// nominal end; source publication latency has not been independently proven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoricalSourceAvailability {
    PublicationTimeUnverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoricalGraphMode {
    HistoricalCounterfactual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoricalGraphBarReason {
    InsufficientWarmup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalGraphBarDiagnostic {
    pub reason: HistoricalGraphBarReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalGraphDecision {
    /// False when a missing observation invokes the explicit Hold/Flat policy.
    pub signal_known: bool,
    pub action: GraphAction,
}

/// Warmup unknown is distinct from an actual, possibly policy-derived action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum HistoricalGraphBarOutcome {
    Decision(HistoricalGraphDecision),
    Unknown(HistoricalGraphBarDiagnostic),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalGraphSignalRow {
    /// Immutable candle OPEN (UTC). Not a claimed observation/arrival time.
    pub bar_open_ms: u64,
    /// Nominal exclusive candle end, without confirmed publication timestamp.
    pub bar_end_exclusive_ms: u64,
    pub outcome: HistoricalGraphBarOutcome,
}

/// Exact-content Research replay evidence: no wall clock, `produced_at_ms`,
/// live availability assertion, financial identity or execution capability.
/// Equal pinned source + graph version must yield equal serialized evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalGraphSignalEvidence {
    pub schema: String,
    pub mode: HistoricalGraphMode,
    pub source_availability: HistoricalSourceAvailability,
    pub strategy_id: SignalDefinitionId,
    pub strategy_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub dataset_artifact_id: ResearchSha256Ref,
    pub dataset_hash: ResearchSha256Ref,
    pub graph_sha256: SignalSourceDigest,
    pub source_sha256: SignalSourceDigest,
    pub rows: Vec<HistoricalGraphSignalRow>,
}
impl HistoricalGraphSignalEvidence {
    pub const SCHEMA: &'static str = "okx.research.historical-graph-replay/v1";
}

/// Stable diagnostic reasons, separate from row-level warmup and from any
/// implication that a Research result can be admitted to Engine for trading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoricalGraphReason {
    PinnedUnavailable,
    Invalid,
    Mismatch,
    ResourceBusy,
    BarsLimit,
    InvalidGraph,
    EvaluationFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalGraphDiagnostic {
    pub reason: HistoricalGraphReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_diagnostic: Option<CompositionDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum HistoricalGraphSignalOutcome {
    Evidence(Box<HistoricalGraphSignalEvidence>),
    Unknown(HistoricalGraphDiagnostic),
    Error(HistoricalGraphDiagnostic),
}

impl SignalRequest {
    pub fn valid(&self) -> bool {
        !self.closes.is_empty()
            && self.closes.len() <= 10_000
            && self.parameters.validate().is_ok()
            && !self.strategy_id.is_empty()
            && self.strategy_id.len() <= 128
            && self
                .closes
                .iter()
                .all(|bar| bar.close.is_finite() && bar.close > 0.0 && bar.time_ms > 0)
            && self
                .closes
                .windows(2)
                .all(|pair| pair[0].time_ms < pair[1].time_ms)
    }
}

/// A mathematical result, never an authorization for trade execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalPosition {
    Long,
    Short,
    Flat,
    Warmup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalDecision {
    pub schema: String,
    pub last_closed_ms: u64,
    pub observed_bars: usize,
    pub position: SignalPosition,
}

impl SignalDecision {
    pub const SCHEMA: &'static str = "okx.research.signal/v1";

    pub fn matches_request(&self, request: &SignalRequest) -> bool {
        self.schema == Self::SCHEMA
            && self.last_closed_ms == request.closes.last().map_or(0, |bar| bar.time_ms)
            && self.observed_bars == request.closes.len()
    }
}

/// Research's untrusted proposal to the financial owner. This has no account
/// credentials, risk limit, order constraints or exchange-send capability.
/// Engine must check it against its own installed strategy and policy before
/// *any* durable claim; decoding this DTO alone grants no authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategySignalProposal {
    pub schema: String,
    pub instance_id: SignalInstanceId,
    pub definition_id: SignalDefinitionId,
    pub definition_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    pub last_closed_ms: u64,
    /// Source-observed availability of that closed bar; not merely its market timestamp.
    pub available_at_ms: u64,
    pub produced_at_ms: u64,
    pub expires_at_ms: u64,
    /// Digest of the exact source input verified independently by Engine.
    /// Existing Engine SQL claims use the canonical `(last_time_ms, bars)` digest.
    pub source_digest: SignalSourceDigest,
    pub position: SignalPosition,
}

/// A confirmed public input snapshot and strategy identity. Financial context
/// and account credentials never cross this request boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategySignalInput {
    pub instance_id: SignalInstanceId,
    pub definition_id: SignalDefinitionId,
    pub definition_version: SignalDefinitionVersion,
    pub instrument: SignalInstrumentId,
    pub timeframe_ms: u64,
    pub available_at_ms: u64,
    pub prices: SignalRequest,
}

impl StrategySignalInput {
    pub fn valid_at(&self, now_ms: u64) -> bool {
        self.prices.valid()
            && self.prices.strategy_id == self.definition_id.as_str()
            && self.timeframe_ms >= 1_000
            && self.available_at_ms <= now_ms
            && self.prices.closes.last().is_some_and(|bar| {
                bar.time_ms < self.available_at_ms
                    && now_ms.saturating_sub(bar.time_ms) <= self.timeframe_ms.saturating_mul(2)
            })
    }
}

impl StrategySignalProposal {
    pub const SCHEMA: &'static str = "okx.research.strategy-proposal/v1";
    /// Only a fresh, closed-bar, bounded-lifetime proposal can reach Engine's
    /// separate admission stage. A duplicate is handled by its SQL claim.
    pub fn valid_at(&self, now_ms: u64) -> bool {
        self.schema == Self::SCHEMA
            && self.timeframe_ms >= 1000
            && self.last_closed_ms > 0
            && self.last_closed_ms < self.available_at_ms
            && self.available_at_ms <= self.produced_at_ms
            && self.produced_at_ms <= now_ms
            && now_ms < self.expires_at_ms
            && self.expires_at_ms.saturating_sub(self.produced_at_ms) <= 60_000
            && self.expires_at_ms > self.produced_at_ms
            && self
                .last_closed_ms
                .checked_add(self.timeframe_ms.saturating_mul(2))
                .is_some_and(|limit| now_ms <= limit)
            && self.position != SignalPosition::Warmup
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainStatus {
    pub active_jobs: u64,
}

impl WorkerReply {
    pub fn product(self) -> Result<Value, String> {
        match self {
            Self::Product(value) => Ok(value),
            _ => Err("WORKER_REPLY_KIND_MISMATCH".into()),
        }
    }
    pub fn signal(self) -> Result<SignalDecision, String> {
        match self {
            Self::Signal(value) => Ok(value),
            _ => Err("WORKER_REPLY_KIND_MISMATCH".into()),
        }
    }
    pub fn graph_signal(self) -> Result<GraphSignalOutcome, String> {
        match self {
            Self::GraphSignal(value) => Ok(value),
            _ => Err("WORKER_REPLY_KIND_MISMATCH".into()),
        }
    }
    pub fn historical_graph_signal(self) -> Result<HistoricalGraphSignalOutcome, String> {
        match self {
            Self::HistoricalGraphSignal(value) => Ok(value),
            _ => Err("WORKER_REPLY_KIND_MISMATCH".into()),
        }
    }
    pub fn drain(self) -> Result<DrainStatus, String> {
        match self {
            Self::Draining(value) => Ok(value),
            _ => Err("WORKER_REPLY_KIND_MISMATCH".into()),
        }
    }
    pub fn shutdown(self) -> Result<(), String> {
        match self {
            Self::Shutdown => Ok(()),
            _ => Err("WORKER_REPLY_KIND_MISMATCH".into()),
        }
    }
}

#[cfg(test)]
mod reply_contract_tests {
    use super::*;

    fn proposal() -> StrategySignalProposal {
        StrategySignalProposal {
            schema: StrategySignalProposal::SCHEMA.into(),
            instance_id: SignalInstanceId::new("strategy-A".into()).unwrap(),
            definition_id: SignalDefinitionId::new("ema_cross_v1".into()).unwrap(),
            definition_version: SignalDefinitionVersion::new("4".into()).unwrap(),
            instrument: SignalInstrumentId::new("BTC-USDT-SWAP".into()).unwrap(),
            timeframe_ms: 60_000,
            last_closed_ms: 60_000,
            available_at_ms: 60_500,
            produced_at_ms: 61_000,
            expires_at_ms: 71_000,
            source_digest: SignalSourceDigest::new("a".repeat(64)).unwrap(),
            position: SignalPosition::Long,
        }
    }

    #[test]
    fn untrusted_signal_proposal_rejects_future_expired_stale_and_financial_fields() {
        let p = proposal();
        assert!(p.valid_at(65_000));
        assert!(!p.valid_at(60_999)); // Not yet produced.
        assert!(!p.valid_at(71_000)); // An expired proposal cannot arm risk.
        let mut future = p.clone();
        future.available_at_ms = 62_000;
        assert!(!future.valid_at(65_000));
        let mut stale = p.clone();
        // Two closed-bar intervals are allowed. With a 1s interval, this
        // otherwise causal bar is already outside that window at 65s.
        stale.timeframe_ms = 1_000;
        assert!(!stale.valid_at(65_000));
        let mut slow = p.clone();
        slow.expires_at_ms = 121_001;
        assert!(!slow.valid_at(65_000));
        let mut warmup = p.clone();
        warmup.position = SignalPosition::Warmup;
        assert!(!warmup.valid_at(65_000));
        let encoded = serde_json::to_value(p).unwrap();
        for field in ["account", "private_key", "order", "max_loss_usd", "post"] {
            let mut injected = encoded.clone();
            injected[field] = serde_json::json!("unauthorized");
            assert!(serde_json::from_value::<StrategySignalProposal>(injected).is_err());
        }
        assert!(SignalSourceDigest::new("a".repeat(63)).is_err());
        assert!(SignalSourceDigest::new("A".repeat(64)).is_err());
        assert!(SignalInstanceId::new("unsafe/id".into()).is_err());
    }

    #[test]
    fn signal_ipc_rejects_noncausal_inputs_and_has_no_financial_commands() {
        let request = SignalRequest {
            strategy_id: "ema_cross_v1".into(),
            parameters: crate::analytics::EmaParameters { fast: 2, slow: 4 },
            closes: (1..=4)
                .map(|time_ms| ClosedPrice {
                    time_ms,
                    close: 100.0,
                })
                .collect(),
        };
        assert!(request.valid());
        let outcome = SignalDecision {
            schema: SignalDecision::SCHEMA.into(),
            last_closed_ms: 4,
            observed_bars: 4,
            position: SignalPosition::Flat,
        };
        assert!(outcome.matches_request(&request));
        let decoded = serde_json::from_slice::<WorkerReply>(
            &serde_json::to_vec(&WorkerReply::Signal(outcome)).unwrap(),
        )
        .unwrap()
        .signal()
        .unwrap();
        assert_eq!(decoded.position, SignalPosition::Flat);
        let mut invalid = request.clone();
        invalid.closes[1].time_ms = invalid.closes[0].time_ms;
        assert!(!invalid.valid());
        invalid = request;
        invalid.closes[0].close = f64::INFINITY;
        assert!(!invalid.valid());
        assert!(
            WorkerReply::Product(serde_json::json!({"position":"long"}))
                .signal()
                .is_err()
        );
    }

    #[test]
    fn control_replies_have_explicit_kinds_and_product_cannot_authorize_drain() {
        let drain = WorkerReply::Draining(DrainStatus { active_jobs: 2 });
        let bytes = serde_json::to_vec(&drain).unwrap();
        assert_eq!(
            serde_json::from_slice::<WorkerReply>(&bytes)
                .unwrap()
                .drain()
                .unwrap()
                .active_jobs,
            2
        );
        assert!(
            WorkerReply::Product(serde_json::json!({"active_jobs": 0}))
                .drain()
                .is_err()
        );
        assert!(WorkerReply::Shutdown.product().is_err());
        assert!(
            WorkerReply::Draining(DrainStatus { active_jobs: 0 })
                .shutdown()
                .is_err()
        );
        for malformed in [
            r#"{"type":"draining","data":{"active_jobs":-1}}"#,
            r#"{"type":"draining","data":{"active_jobs":0,"ready":true}}"#,
            r#"{"type":"unknown"}"#,
        ] {
            assert!(serde_json::from_str::<WorkerReply>(malformed).is_err());
        }
    }
}

#[cfg(test)]
mod graph_signal_contract_tests {
    use super::*;
    use crate::strategy_contract::{GRAPH_SIGNAL_VERSION, GraphAction, GraphPosition};

    fn request() -> GraphSignalInput {
        GraphSignalInput {
            schema: GraphSignalInput::SCHEMA.into(),
            strategy_id: SignalDefinitionId::new("causal-rising".into()).unwrap(),
            strategy_version: SignalDefinitionVersion::new("1".into()).unwrap(),
            instrument: SignalInstrumentId::new("BTC-USDT-SWAP".into()).unwrap(),
            timeframe_ms: 60_000,
            available_at_ms: 181_000,
            spec: serde_json::from_value(serde_json::json!({
                "version": GRAPH_SIGNAL_VERSION,
                "graph": {
                    "version": "okx.market.composition/v1",
                    "steps": [
                        {"id":"return", "op":"returns_series", "input":"close"},
                        {"id":"buy", "op":"greater_than", "input":"return", "threshold":0.0}
                    ],
                    "result_steps":["buy"]
                },
                "signal_step":"buy",
                "target_if_true":1,
                "target_if_false":0,
                "missing":"hold"
            }))
            .unwrap(),
            bars: [100.0, 110.0, 90.0]
                .into_iter()
                .enumerate()
                .map(|(index, close)| GraphClosedBar {
                    time_ms: (index as u64 + 1) * 60_000,
                    open: Some(close),
                    high: Some(close),
                    low: Some(close),
                    close: Some(close),
                    volume: Some(0.0),
                })
                .collect(),
        }
    }

    fn proposal(input: &GraphSignalInput, action: GraphAction) -> GraphSignalProposal {
        GraphSignalProposal {
            schema: GraphSignalProposal::SCHEMA.into(),
            strategy_id: input.strategy_id.clone(),
            strategy_version: input.strategy_version.clone(),
            instrument: input.instrument.clone(),
            timeframe_ms: input.timeframe_ms,
            graph_sha256: SignalSourceDigest::new("a".repeat(64)).unwrap(),
            source_sha256: SignalSourceDigest::new("b".repeat(64)).unwrap(),
            last_closed_ms: 180_000,
            available_at_ms: input.available_at_ms,
            produced_at_ms: 181_500,
            observed_bars: 3,
            signal_known: true,
            action,
        }
    }

    #[test]
    fn captured_evidence_wire_and_admitted_scope_are_bound() {
        let input = request();
        let mut captured_request = CapturedGraphSignalRequest {
            schema: CapturedGraphSignalRequest::SCHEMA.into(),
            strategy_id: input.strategy_id.clone(),
            strategy_version: input.strategy_version.clone(),
            instrument: input.instrument.clone(),
            timeframe_ms: input.timeframe_ms,
            limit: 3,
            spec: input.spec.clone(),
        };
        let mut projection = proposal(&input, GraphAction::SetTarget(GraphPosition::Long));
        projection.available_at_ms = 240_001;
        projection.produced_at_ms = 240_002;
        let digest = projection.graph_sha256.clone();
        let evidence = CapturedGraphSignalEvidence {
            schema: CapturedGraphSignalEvidence::SCHEMA.into(),
            source_kind: CapturedGraphSourceKind::VerifiedResearchCapture,
            proposal: projection,
        };
        let bound = |value: &CapturedGraphSignalEvidence| {
            value.matches_request(&captured_request, &digest, 240_000, 240_003)
        };
        assert!(bound(&evidence));

        let outcome = CapturedGraphSignalOutcome::Proposal(Box::new(evidence.clone()));
        let wire = serde_json::to_value(&outcome).unwrap();
        assert_eq!(wire["kind"], "proposal");
        assert_eq!(wire["data"]["source_kind"], "verified_research_capture");
        assert_eq!(
            serde_json::from_value::<CapturedGraphSignalOutcome>(wire.clone()).unwrap(),
            outcome
        );
        for field in ["first_published_at_ms", "bars", "order_id"] {
            let mut forged = wire.clone();
            forged["data"][field] = serde_json::json!(1);
            assert!(serde_json::from_value::<CapturedGraphSignalOutcome>(forged).is_err());
        }
        let mut forged = wire.clone();
        forged["data"]["source_kind"] = serde_json::json!("caller_supplied");
        assert!(serde_json::from_value::<CapturedGraphSignalOutcome>(forged).is_err());
        let diagnostic = CapturedGraphSignalOutcome::Unknown(GraphSignalDiagnostic {
            reason: GraphSignalReason::SourceUnavailable,
            composition_diagnostic: None,
        });
        let mut diagnostic_wire = serde_json::to_value(&diagnostic).unwrap();
        assert_eq!(
            serde_json::from_value::<CapturedGraphSignalOutcome>(diagnostic_wire.clone()).unwrap(),
            diagnostic
        );
        diagnostic_wire["data"]["proposal"] = wire["data"]["proposal"].clone();
        assert!(serde_json::from_value::<CapturedGraphSignalOutcome>(diagnostic_wire).is_err());
        for (field, value) in [
            ("schema", serde_json::json!("wrong/v1")),
            ("strategy_id", serde_json::json!("other")),
            ("strategy_version", serde_json::json!("2")),
            ("instrument", serde_json::json!("ETH-USDT")),
            ("timeframe_ms", serde_json::json!(180_000)),
            ("graph_sha256", serde_json::json!("c".repeat(64))),
            ("observed_bars", serde_json::json!(0)),
            ("observed_bars", serde_json::json!(4)),
            ("last_closed_ms", serde_json::json!(60_000)),
            ("last_closed_ms", serde_json::json!(180_002)),
            ("available_at_ms", serde_json::json!(239_999)),
            ("available_at_ms", serde_json::json!(240_003)),
            ("produced_at_ms", serde_json::json!(240_004)),
            (
                "action",
                serde_json::json!({"action":"set_target","position":"short"}),
            ),
            ("action", serde_json::json!({"action":"hold"})),
            ("signal_known", serde_json::json!(false)),
        ] {
            let mut forged = wire["data"].clone();
            forged["proposal"][field] = value;
            let forged = serde_json::from_value::<CapturedGraphSignalEvidence>(forged).unwrap();
            assert!(!bound(&forged), "{field}");
        }

        let mut hold = evidence.clone();
        hold.proposal.signal_known = false;
        hold.proposal.action = GraphAction::Hold;
        assert!(bound(&hold));

        captured_request.limit = 100;
        assert!(evidence.matches_request(&captured_request, &digest, 240_000, 240_003));
        captured_request.limit = 101;
        assert!(!evidence.matches_request(&captured_request, &digest, 240_000, 240_003));
    }

    #[test]
    fn graph_signal_wire_has_closed_actions_distinct_diagnostic_outcomes() {
        let input = request();
        assert!(input.valid_at(181_500));
        // Historical Research must remain replayable long after its candles.
        assert!(input.valid_at(1_000_000_000_000));
        let hold = proposal(&input, GraphAction::Hold);
        let flat = proposal(&input, GraphAction::SetTarget(GraphPosition::Flat));
        assert_ne!(
            serde_json::to_value(&hold).unwrap()["action"],
            serde_json::to_value(&flat).unwrap()["action"]
        );
        assert!(hold.matches_input(&input));
        for outcome in [
            GraphSignalOutcome::Proposal(hold),
            GraphSignalOutcome::Proposal(flat),
            GraphSignalOutcome::Unknown(GraphSignalDiagnostic {
                reason: GraphSignalReason::InsufficientWarmup,
                composition_diagnostic: None,
            }),
            GraphSignalOutcome::Error(GraphSignalDiagnostic {
                reason: GraphSignalReason::InvalidGraph,
                composition_diagnostic: None,
            }),
        ] {
            let reply = WorkerReply::GraphSignal(outcome.clone());
            let decoded =
                serde_json::from_slice::<WorkerReply>(&serde_json::to_vec(&reply).unwrap())
                    .unwrap()
                    .graph_signal()
                    .unwrap();
            assert_eq!(decoded, outcome);
        }
        assert!(
            WorkerReply::Product(serde_json::json!({"kind":"proposal"}))
                .graph_signal()
                .is_err()
        );
    }

    #[test]
    fn graph_signal_rejects_noncausal_source_and_unauthorized_fields() {
        let input = request();
        let original = input.source_preimage().unwrap();
        assert_eq!(
            &original[.."okx.research.graph-source/v1\0".len()],
            b"okx.research.graph-source/v1\0"
        );
        assert_eq!(input.source_preimage().unwrap(), original);
        let mut changed = input.clone();
        changed.bars[1].volume = Some(1.0);
        assert_ne!(changed.source_preimage().unwrap(), original);
        changed = input.clone();
        changed.bars[1].time_ms = changed.bars[0].time_ms;
        assert!(!changed.valid_at(181_500));
        assert!(changed.source_preimage().is_err());
        changed = input.clone();
        changed.bars[1].close = Some(f64::INFINITY);
        assert!(!changed.valid_at(181_500));
        assert!(changed.source_preimage().is_err());
        changed = input.clone();
        changed.bars[1].low = Some(150.0);
        assert!(!changed.valid_at(181_500));
        changed = input.clone();
        changed.available_at_ms = input.bars.last().unwrap().time_ms;
        assert!(!changed.valid_at(181_500));
        changed = input.clone();
        changed.bars[2].time_ms = i64::MAX as u64 + 1;
        assert!(!changed.valid_at(181_500));
        changed = input.clone();
        changed.schema = "okx.research.graph-signal-input/v2".into();
        assert!(!changed.valid_at(181_500));

        for forbidden in ["account", "order", "risk", "execution", "private_key"] {
            let mut wire = serde_json::to_value(&input).unwrap();
            wire[forbidden] = serde_json::json!("not allowed");
            assert!(serde_json::from_value::<GraphSignalInput>(wire).is_err());
            let mut wire = serde_json::to_value(proposal(
                &input,
                GraphAction::SetTarget(GraphPosition::Long),
            ))
            .unwrap();
            wire[forbidden] = serde_json::json!("not allowed");
            assert!(serde_json::from_value::<GraphSignalProposal>(wire).is_err());
        }
        let mut malformed =
            serde_json::to_value(GraphSignalOutcome::Unknown(GraphSignalDiagnostic {
                reason: GraphSignalReason::SourceUnavailable,
                composition_diagnostic: None,
            }))
            .unwrap();
        malformed["data"]["extra"] = serde_json::json!(true);
        assert!(serde_json::from_value::<GraphSignalOutcome>(malformed).is_err());
    }
}

#[cfg(test)]
mod historical_graph_replay_contract_tests {
    use super::*;
    use crate::strategy_contract::{GRAPH_SIGNAL_VERSION, GraphPosition};

    fn request() -> HistoricalGraphSignalRequest {
        HistoricalGraphSignalRequest {
            schema: HistoricalGraphSignalRequest::SCHEMA.into(),
            strategy_id: SignalDefinitionId::new("research-historical-graph".into()).unwrap(),
            strategy_version: SignalDefinitionVersion::new("1".into()).unwrap(),
            instrument: SignalInstrumentId::new("BTC-USDT".into()).unwrap(),
            timeframe_ms: 60_000,
            start_ms: 0,
            end_ms: 180_000,
            dataset_artifact_id: ResearchSha256Ref::new(format!("sha256:{}", "a".repeat(64)))
                .unwrap(),
            spec: serde_json::from_value(serde_json::json!({
                "version": GRAPH_SIGNAL_VERSION,
                "graph": {
                    "version": "okx.market.composition/v1",
                    "steps": [
                        {"id":"return", "op":"returns_series", "input":"close"},
                        {"id":"buy", "op":"greater_than", "input":"return", "threshold":0.0}
                    ],
                    "result_steps":["buy"]
                },
                "signal_step":"buy",
                "target_if_true":1,
                "target_if_false":0,
                "missing":"hold"
            }))
            .unwrap(),
        }
    }

    fn evidence(request: &HistoricalGraphSignalRequest) -> HistoricalGraphSignalEvidence {
        HistoricalGraphSignalEvidence {
            schema: HistoricalGraphSignalEvidence::SCHEMA.into(),
            mode: HistoricalGraphMode::HistoricalCounterfactual,
            source_availability: HistoricalSourceAvailability::PublicationTimeUnverified,
            strategy_id: request.strategy_id.clone(),
            strategy_version: request.strategy_version.clone(),
            instrument: request.instrument.clone(),
            timeframe_ms: request.timeframe_ms,
            start_ms: request.start_ms,
            end_ms: request.end_ms,
            dataset_artifact_id: request.dataset_artifact_id.clone(),
            dataset_hash: ResearchSha256Ref::new(format!("sha256:{}", "b".repeat(64))).unwrap(),
            graph_sha256: SignalSourceDigest::new("c".repeat(64)).unwrap(),
            source_sha256: SignalSourceDigest::new("d".repeat(64)).unwrap(),
            rows: vec![
                HistoricalGraphSignalRow {
                    bar_open_ms: 0,
                    bar_end_exclusive_ms: 60_000,
                    outcome: HistoricalGraphBarOutcome::Unknown(HistoricalGraphBarDiagnostic {
                        reason: HistoricalGraphBarReason::InsufficientWarmup,
                    }),
                },
                HistoricalGraphSignalRow {
                    bar_open_ms: 60_000,
                    bar_end_exclusive_ms: 120_000,
                    outcome: HistoricalGraphBarOutcome::Decision(HistoricalGraphDecision {
                        signal_known: false,
                        action: GraphAction::Hold,
                    }),
                },
                HistoricalGraphSignalRow {
                    bar_open_ms: 120_000,
                    bar_end_exclusive_ms: 180_000,
                    outcome: HistoricalGraphBarOutcome::Decision(HistoricalGraphDecision {
                        signal_known: true,
                        action: GraphAction::SetTarget(GraphPosition::Flat),
                    }),
                },
            ],
        }
    }

    #[test]
    fn immutable_pinned_reference_and_request_are_strict_bounded_data_only() {
        for invalid in [
            "a".repeat(64),
            format!("sha256:{}", "a".repeat(63)),
            format!("SHA256:{}", "a".repeat(64)),
            format!("sha256:{}", "A".repeat(64)),
            format!("sha256:{}", "g".repeat(64)),
        ] {
            assert!(ResearchSha256Ref::new(invalid.clone()).is_err());
            assert!(
                serde_json::from_value::<ResearchSha256Ref>(serde_json::json!(invalid)).is_err()
            );
        }
        let initial = request();
        assert!(initial.valid());
        assert_eq!(
            serde_json::from_slice::<HistoricalGraphSignalRequest>(
                &serde_json::to_vec(&initial).unwrap()
            )
            .unwrap(),
            initial
        );
        for forbidden in [
            "available_at_ms",
            "produced_at_ms",
            "account",
            "order",
            "execution",
            "observed_bars",
        ] {
            let mut wire = serde_json::to_value(&initial).unwrap();
            wire[forbidden] = serde_json::json!(120_000);
            assert!(serde_json::from_value::<HistoricalGraphSignalRequest>(wire).is_err());
        }
        let mut invalid = initial.clone();
        invalid.schema = "okx.research.historical-graph-replay-input/v2".into();
        assert!(!invalid.valid());
        invalid = initial.clone();
        invalid.end_ms = invalid.start_ms;
        assert!(!invalid.valid());
        invalid = initial.clone();
        invalid.timeframe_ms = 61_000;
        assert!(!invalid.valid());
        invalid = initial.clone();
        invalid.end_ms = 600_060_000;
        assert!(invalid.valid()); // Loader must diagnose BarsLimit before materializing.
        invalid = initial.clone();
        invalid.end_ms = i64::MAX as u64 + 1;
        assert!(!invalid.valid());
        let wire =
            serde_json::to_value(ResearchCommand::ReplayPinnedGraphSignal { request: initial })
                .unwrap();
        assert_eq!(wire["type"], "replay_pinned_graph_signal");
        assert_eq!(
            serde_json::from_value::<ResearchCommand>(wire)
                .unwrap()
                .lane(),
            ResearchLane::Work
        );
    }

    #[test]
    fn historical_replay_outcomes_keep_warmup_hold_flat_and_faults_distinct() {
        let req = request();
        let sample = evidence(&req);
        let outcomes = [
            HistoricalGraphSignalOutcome::Evidence(Box::new(sample.clone())),
            HistoricalGraphSignalOutcome::Unknown(HistoricalGraphDiagnostic {
                reason: HistoricalGraphReason::PinnedUnavailable,
                composition_diagnostic: None,
            }),
            HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
                reason: HistoricalGraphReason::Invalid,
                composition_diagnostic: None,
            }),
            HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
                reason: HistoricalGraphReason::Mismatch,
                composition_diagnostic: None,
            }),
            HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
                reason: HistoricalGraphReason::ResourceBusy,
                composition_diagnostic: None,
            }),
            HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
                reason: HistoricalGraphReason::BarsLimit,
                composition_diagnostic: None,
            }),
            HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
                reason: HistoricalGraphReason::InvalidGraph,
                composition_diagnostic: None,
            }),
            HistoricalGraphSignalOutcome::Error(HistoricalGraphDiagnostic {
                reason: HistoricalGraphReason::EvaluationFailed,
                composition_diagnostic: None,
            }),
        ];
        for outcome in outcomes {
            let reply = WorkerReply::HistoricalGraphSignal(outcome.clone());
            let bytes = serde_json::to_vec(&reply).unwrap();
            let decoded = serde_json::from_slice::<WorkerReply>(&bytes)
                .unwrap()
                .historical_graph_signal()
                .unwrap();
            assert_eq!(decoded, outcome);
        }
        let wire = serde_json::to_value(&sample).unwrap();
        assert_eq!(wire["mode"], "historical_counterfactual");
        assert_eq!(wire["source_availability"], "publication_time_unverified");
        assert_eq!(wire["rows"][0]["outcome"]["kind"], "unknown");
        assert_eq!(wire["rows"][1]["outcome"]["kind"], "decision");
        assert_eq!(wire["rows"][1]["outcome"]["data"]["signal_known"], false);
        assert_ne!(
            wire["rows"][1]["outcome"]["data"]["action"],
            wire["rows"][2]["outcome"]["data"]["action"]
        );
        for forbidden in ["available_at_ms", "produced_at_ms", "account", "order"] {
            assert!(!wire.to_string().contains(forbidden));
            let mut invalid = wire.clone();
            invalid[forbidden] = serde_json::json!(120_000);
            assert!(serde_json::from_value::<HistoricalGraphSignalEvidence>(invalid).is_err());
        }
        let mut invalid = wire;
        invalid["rows"][0]["outcome"]["data"]["extra"] = serde_json::json!(1);
        assert!(serde_json::from_value::<HistoricalGraphSignalEvidence>(invalid).is_err());
        assert!(
            WorkerReply::GraphSignal(GraphSignalOutcome::Unknown(GraphSignalDiagnostic {
                reason: GraphSignalReason::InsufficientWarmup,
                composition_diagnostic: None,
            }))
            .historical_graph_signal()
            .is_err()
        );
        assert!(
            WorkerReply::HistoricalGraphSignal(HistoricalGraphSignalOutcome::Evidence(Box::new(
                sample,
            )))
            .graph_signal()
            .is_err()
        );
    }

    #[test]
    fn canonical_graph_source_preimage_preserves_prior_live_contract() {
        let initial = request();
        let bars = (0..3)
            .map(|index| GraphClosedBar {
                time_ms: index * 60_000 + 60_000,
                open: Some(100.0),
                high: Some(120.0),
                low: Some(90.0),
                close: Some(110.0),
                volume: Some(1.0),
            })
            .collect::<Vec<_>>();
        let live = GraphSignalInput {
            schema: GraphSignalInput::SCHEMA.into(),
            strategy_id: initial.strategy_id.clone(),
            strategy_version: initial.strategy_version.clone(),
            instrument: initial.instrument.clone(),
            timeframe_ms: initial.timeframe_ms,
            available_at_ms: 240_000,
            spec: initial.spec,
            bars: bars.clone(),
        };
        assert_eq!(
            live.source_preimage().unwrap(),
            graph_source_preimage(&initial.instrument, initial.timeframe_ms, &bars).unwrap()
        );
        let mut invalid = bars;
        invalid[1].time_ms = invalid[0].time_ms;
        assert!(
            graph_source_preimage(&initial.instrument, initial.timeframe_ms, &invalid).is_err()
        );
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublicSourceRequest {
    /// Stable catalog of bounded public market GETs. Research owns parsing;
    /// Agent still owns HTTP admission, venue and the shared rate budget.
    CatalogPage {
        route: String,
        instrument: String,
        after: Option<String>,
        before: Option<String>,
        limit: u16,
    },
    Candles {
        instrument: String,
        bar: String,
        after: Option<String>,
        before: Option<String>,
        limit: u16,
        queued: bool,
    },
    Funding {
        instrument: String,
        after: Option<String>,
        before: Option<String>,
        limit: u16,
    },
    Reference {
        instrument: String,
    },
    Ticker {
        instrument: String,
    },
    OpenInterest {
        instrument: String,
        period: String,
    },
}
pub(crate) fn valid_public_source_symbol(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
}

/// Preserve the venue family (including USD_UM) for the delivery GET.
pub fn dated_instrument_family(instrument: &str) -> Option<&str> {
    okx_research_domain::dated_identity::DatedIdentity::parse(instrument)
        .map(|identity| identity.family)
}

impl PublicSourceRequest {
    pub fn valid(&self) -> bool {
        let cursor = |s: &Option<String>| {
            s.as_ref()
                .is_none_or(|s| s.len() <= 32 && s.bytes().all(|b| b.is_ascii_digit()))
        };
        match self {
            Self::CatalogPage {
                route,
                instrument,
                after,
                before,
                limit,
            } => {
                (valid_public_source_symbol(instrument)
                    || dated_instrument_family(instrument).is_some())
                    && (1..=100).contains(limit)
                    && cursor(after)
                    && cursor(before)
                    && after.as_ref().is_none_or(|value| !value.is_empty())
                    && before.as_ref().is_none_or(|value| !value.is_empty())
                    && match route.as_str() {
                        "history_trades" => true,
                        "recent_trades" => after.is_none() && before.is_none(),
                        "dated_reference" => {
                            dated_instrument_family(instrument).is_some()
                                && after.is_none()
                                && before.is_none()
                                && *limit == 1
                        }
                        "dated_delivery" => {
                            dated_instrument_family(instrument).is_some()
                                && before.is_none()
                                && after.is_some()
                        }
                        _ => false,
                    }
            }
            Self::Candles {
                instrument,
                bar,
                after,
                before,
                limit,
                ..
            } => {
                (valid_public_source_symbol(instrument)
                    || dated_instrument_family(instrument).is_some())
                    && !bar.is_empty()
                    && bar.len() <= 16
                    && bar.bytes().all(|b| b.is_ascii_alphanumeric())
                    && cursor(after)
                    && cursor(before)
                    && (1..=100).contains(limit)
            }
            Self::Funding {
                instrument,
                after,
                before,
                limit,
            } => {
                valid_public_source_symbol(instrument)
                    && cursor(after)
                    && cursor(before)
                    && (1..=100).contains(limit)
            }
            Self::Reference { instrument } | Self::Ticker { instrument } => {
                valid_public_source_symbol(instrument)
            }
            Self::OpenInterest { instrument, period } => {
                valid_public_source_symbol(instrument)
                    && !period.is_empty()
                    && period.len() <= 16
                    && period.bytes().all(|b| b.is_ascii_alphanumeric())
            }
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicSourceHttpDelivery {
    /// Explicit host HttpTransport::send calls, not redirects or wire-level sends.
    pub transport_send_invocations: u64,
    pub response_status: u16,
    /// Body bytes returned by the host transport, not total network traffic.
    pub response_body_bytes: u64,
}
/// Raw, provenance-bearing public rows for Research-owned source adapters.
/// The Agent never accepts arbitrary URL, method, host or query parameters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicCatalogCapture {
    pub route: String,
    pub raw_body: Vec<u8>,
    pub rows: Vec<Value>,
    pub acquired_at_ms: String,
    pub http_delivery: PublicSourceHttpDelivery,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicCandleCapture {
    pub raw_body: Vec<u8>,
    pub rows: Vec<HistoryCandle>,
    pub acquired_at_ms: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_delivery: Option<PublicSourceHttpDelivery>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicFundingCapture {
    pub raw_body: Vec<u8>,
    pub rows: Vec<FundingHistoryEvent>,
    pub acquired_at_ms: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_delivery: Option<PublicSourceHttpDelivery>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicReferenceInstrument {
    pub contract_type: Option<String>,
    pub contract_value: Option<String>,
    /// Unit of ctVal. Without this, ctVal cannot be converted to base assets.
    /// Optional on the wire so an older native peer can still be decoded;
    /// consumers must reject its absence before using contract economics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_value_currency: Option<String>,
    /// Settlement unit of realized PnL and funding. Older IPC peers omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle_currency: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicReferenceCapture {
    pub raw_body: Vec<u8>,
    pub instrument: PublicReferenceInstrument,
    pub reference_generation: String,
    pub acquired_at_ms: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_delivery: Option<PublicSourceHttpDelivery>,
}
#[cfg(test)]
mod t10_http_delivery_contract_tests {
    use super::*;

    #[test]
    fn legacy_candle_reply_is_unmeasured_and_new_receipt_is_additive() {
        let old_reply = serde_json::json!({
            "type": "candles",
            "data": {"raw_body": [1, 2, 3], "rows": [], "acquired_at_ms": "1"}
        });
        let legacy: PublicSourceReply = serde_json::from_value(old_reply.clone()).unwrap();
        let PublicSourceReply::Candles(capture) = legacy else {
            panic!("expected candles");
        };
        assert!(capture.http_delivery.is_none());
        assert_eq!(
            serde_json::to_value(PublicSourceReply::Candles(capture)).unwrap(),
            old_reply
        );

        let mut new_reply = old_reply.clone();
        new_reply["data"]["http_delivery"] = serde_json::json!({
            "transport_send_invocations": 1,
            "response_status": 200,
            "response_body_bytes": 3
        });
        let modern: PublicSourceReply = serde_json::from_value(new_reply.clone()).unwrap();
        let PublicSourceReply::Candles(capture) = modern else {
            panic!("expected candles");
        };
        assert_eq!(capture.http_delivery.unwrap().response_body_bytes, 3);
        assert_eq!(
            serde_json::to_value(new_reply).unwrap()["data"]["raw_body"],
            old_reply["data"]["raw_body"]
        );
    }
}
#[cfg(test)]
mod reference_unit_contract_tests {
    use super::*;

    #[test]
    fn t02_reference_ipc_preserves_contract_unit_and_decodes_older_peer() {
        let capture = PublicReferenceCapture {
            raw_body: vec![1, 2, 3],
            instrument: PublicReferenceInstrument {
                contract_type: Some("linear".into()),
                contract_value: Some("0.01".into()),
                contract_value_currency: Some("BTC".into()),
                settle_currency: Some("USDT".into()),
            },
            reference_generation: "sha256:example".into(),
            acquired_at_ms: "123456789".into(),
            http_delivery: None,
        };
        let wire = serde_json::to_value(&capture).unwrap();
        assert_eq!(wire["instrument"]["contract_value_currency"], "BTC");
        assert_eq!(wire["instrument"]["settle_currency"], "USDT");
        let roundtrip: PublicReferenceCapture = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            roundtrip.instrument.contract_value_currency.as_deref(),
            Some("BTC")
        );
        assert_eq!(
            roundtrip.instrument.settle_currency.as_deref(),
            Some("USDT")
        );
        let mut old_peer = wire;
        old_peer["instrument"]
            .as_object_mut()
            .unwrap()
            .remove("contract_value_currency");
        old_peer["instrument"]
            .as_object_mut()
            .unwrap()
            .remove("settle_currency");
        let legacy: PublicReferenceCapture = serde_json::from_value(old_peer).unwrap();
        assert_eq!(legacy.instrument.contract_value_currency, None);
        assert_eq!(legacy.instrument.settle_currency, None);
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResearchTicker {
    #[serde(alias = "bidPx")]
    pub bid_price: String,
    #[serde(alias = "askPx")]
    pub ask_price: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResearchOpenInterest {
    pub oi: String,
    pub oi_currency: String,
    pub ts: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum PublicSourceReply {
    CatalogPage(PublicCatalogCapture),
    Candles(PublicCandleCapture),
    Funding(PublicFundingCapture),
    Reference(PublicReferenceCapture),
    Ticker(ResearchTicker),
    OpenInterest(Vec<ResearchOpenInterest>),
}
#[cfg(test)]
mod research_catalog_boundary_tests {
    use super::*;

    fn request(route: &str) -> PublicSourceRequest {
        PublicSourceRequest::CatalogPage {
            route: route.into(),
            instrument: "BTC-USDT-SWAP".into(),
            after: None,
            before: None,
            limit: 100,
        }
    }

    #[test]
    fn finite_public_catalog_accepts_only_registered_gets_and_bounded_fields() {
        assert!(request("recent_trades").valid());
        assert!(request("history_trades").valid());
        for forbidden in [
            "",
            "private_account",
            "/api/v5/trade/order",
            "https://example.com",
        ] {
            assert!(!request(forbidden).valid());
        }
        let mut recent = request("recent_trades");
        if let PublicSourceRequest::CatalogPage { after, .. } = &mut recent {
            *after = Some("123".into());
        }
        assert!(!recent.valid());
        let mut history = request("history_trades");
        if let PublicSourceRequest::CatalogPage { after, .. } = &mut history {
            *after = Some("1&instId=EVIL".into());
        }
        assert!(!history.valid());
        if let PublicSourceRequest::CatalogPage { limit, .. } = &mut history {
            *limit = 101;
        }
        assert!(!history.valid());
    }
}
/// Preserve the existing public source backpressure classification across IPC.
pub fn is_retryable_source_defer(error: &str) -> bool {
    error == "RESEARCH_BATCH_SOURCE_RETRYABLE" || error.contains("OKX rate/backpressure defer:")
}
