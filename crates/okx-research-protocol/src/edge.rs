//! Edge wire shapes for the independently authenticated Research owner.

use crate::analytics::{MarketRequest, PortfolioScenarioRequest, ResearchRequest};
use crate::named_graph::{NamedCapturedGraphSignalReplayRequest, NamedCapturedGraphSignalRequest};
use crate::research_ipc::{CapturedGraphSignalRequest, GraphSignalInput, ResearchLane};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEMA: &str = "okx.direct-transport.frame/v2";
pub const FRAME_LIMIT: usize = 64 * 1024;
/// A public Edge frame is 64 KiB, unlike the 4 MiB private worker IPC frame.
/// Keep caller-supplied graph observations small even for unusually terse JSON.
pub const MAX_EDGE_GRAPH_CLOSED_BARS: usize = 256;
pub const PRODUCT_CONTRACT: &str = "okx.product/v1";
pub const AGENT_RESPONSE_SCHEMA_V1: &str = "okx.agent.response/v1";
const REQUEST_SCHEMA: &str = "okx.agent.request/v1";

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum IncomingFrame {
    HelloAck {
        schema: String,
        session_id: String,
        connection_generation: u64,
    },
    Ping {
        schema: String,
        session_id: String,
        connection_generation: u64,
        nonce: String,
    },
    Pong {
        schema: String,
        session_id: String,
        connection_generation: u64,
        nonce: String,
    },
    Request {
        schema: String,
        session_id: String,
        connection_generation: u64,
        request: Box<ResearchRequestEnvelope>,
        operator_governance: Option<Value>,
    },
}

impl IncomingFrame {
    pub fn validate_incoming_envelope(&self) -> Result<(), &'static str> {
        let (schema, session_id, generation) = match self {
            Self::HelloAck {
                schema,
                session_id,
                connection_generation,
            } => (schema, session_id, connection_generation),
            Self::Ping {
                schema,
                session_id,
                connection_generation,
                nonce,
            }
            | Self::Pong {
                schema,
                session_id,
                connection_generation,
                nonce,
            } => {
                if !valid_token(nonce) {
                    return Err("INVALID_RESEARCH_EDGE_NONCE");
                }
                (schema, session_id, connection_generation)
            }
            Self::Request {
                schema,
                session_id,
                connection_generation,
                request,
                ..
            } => {
                if !request.valid_envelope() {
                    return Err("INVALID_RESEARCH_REQUEST_ENVELOPE");
                }
                (schema, session_id, connection_generation)
            }
        };
        if schema != SCHEMA || !valid_token(session_id) || *generation == 0 {
            return Err("INVALID_RESEARCH_EDGE_ENVELOPE");
        }
        Ok(())
    }
}

fn valid_token(value: &str) -> bool {
    (16..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchRequestEnvelope {
    pub schema: String,
    pub request_id: String,
    pub account: Option<String>,
    operation: ResearchOperation,
}

impl ResearchRequestEnvelope {
    fn valid_envelope(&self) -> bool {
        self.schema == REQUEST_SCHEMA && valid_token(&self.request_id)
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ResearchOperation {
    Market {
        request: MarketRequest,
    },
    MarketCapabilities,
    Research {
        request: ResearchRequest,
    },
    EvaluateGraphSignal {
        request: GraphSignalInput,
    },
    EvaluateCapturedGraphSignal {
        request: CapturedGraphSignalRequest,
    },
    EvaluateCapturedNamedGraphSignal {
        request: NamedCapturedGraphSignalRequest,
    },
    ReplayCapturedNamedGraphSignal {
        request: NamedCapturedGraphSignalReplayRequest,
    },
    PortfolioScenario {
        request: PortfolioScenarioRequest,
    },
    Diagnostics {
        request: ResearchDiagnostics,
    },
    MarketMicrostructure {
        instrument: String,
        size_contracts: Option<String>,
    },
    FindInstruments {
        asset: String,
        settle_currency: Option<String>,
        instrument_type: Option<InstrumentTypeFilter>,
    },
    MarketOverview {
        instrument: String,
    },
    #[serde(other)]
    Forbidden,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResearchDiagnostics {
    account: Option<String>,
    view: Option<String>,
    reference: Option<String>,
    #[serde(rename = "cycle_id")]
    _cycle_id: Option<u64>,
    #[serde(rename = "limit")]
    _limit: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum InstrumentTypeFilter {
    Swap,
    Futures,
}

pub enum ResearchCommand {
    Market(MarketRequest),
    MarketCapabilities,
    Research(ResearchRequest),
    EvaluateGraphSignal(GraphSignalInput),
    EvaluateCapturedGraphSignal(CapturedGraphSignalRequest),
    EvaluateCapturedNamedGraphSignal(NamedCapturedGraphSignalRequest),
    ReplayCapturedNamedGraphSignal(NamedCapturedGraphSignalReplayRequest),
    PortfolioScenario(PortfolioScenarioRequest),
    ExplainJob(Option<String>),
    MarketMicrostructure {
        instrument: String,
        size_contracts: Option<String>,
    },
    FindInstruments {
        asset: String,
        settle_currency: Option<String>,
        instrument_type: Option<InstrumentTypeFilter>,
    },
    MarketOverview {
        instrument: String,
    },
}

impl ResearchCommand {
    /// The Edge socket uses the same command priorities as local Research IPC.
    /// A flooded source/compute lane must not lock out cancellation or status.
    pub fn lane(&self) -> ResearchLane {
        match self {
            Self::Research(ResearchRequest::Cancel { .. }) => ResearchLane::Critical,
            Self::Research(
                ResearchRequest::Status { .. }
                | ResearchRequest::List { .. }
                | ResearchRequest::Capabilities { .. },
            )
            | Self::MarketCapabilities
            | Self::ExplainJob(_) => ResearchLane::Observation,
            _ => ResearchLane::Work,
        }
    }
}

#[cfg(test)]
mod edge_lanes_tests {
    use super::*;

    #[test]
    fn cancellation_and_diagnostics_have_independent_admission_lanes() {
        assert_eq!(
            ResearchCommand::Research(ResearchRequest::Cancel {
                job_id: "job".into(),
                idempotency_key: "cancel".into(),
            })
            .lane(),
            ResearchLane::Critical
        );
        assert_eq!(
            ResearchCommand::Research(ResearchRequest::Status {
                job_id: "job".into()
            })
            .lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            ResearchCommand::Research(ResearchRequest::List {
                limit: 10,
                cursor: None,
            })
            .lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            ResearchCommand::ExplainJob(Some("job".into())).lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            ResearchCommand::MarketCapabilities.lane(),
            ResearchLane::Observation
        );
        assert_eq!(
            ResearchCommand::Research(ResearchRequest::Benchmark {
                idempotency_key: "benchmark".into(),
            })
            .lane(),
            ResearchLane::Work
        );
    }

    #[test]
    fn oos_cost_stress_owner_route_is_work_only_and_rejects_mutable_holdout_input() {
        let wire = serde_json::json!({
            "schema":REQUEST_SCHEMA,
            "request_id":"oos_cost_stress_edge_01",
            "account":null,
            "operation":{
                "type":"research",
                "request":{
                    "action":"graph_grid_oos_cost_stress",
                    "idempotency_key":"oos_cost_stress_01",
                    "source":{"job_id":"a".repeat(64),"result_id":format!("sha256:{}","b".repeat(64))}
                }
            }
        });
        let envelope: ResearchRequestEnvelope = serde_json::from_value(wire.clone()).unwrap();
        let command = ResearchCommand::try_from(envelope).unwrap();
        assert_eq!(command.lane(), ResearchLane::Work);
        assert!(matches!(
            command,
            ResearchCommand::Research(ResearchRequest::GraphGridOosCostStress { .. })
        ));

        let mut forbidden = wire;
        forbidden["operation"]["request"]["scenarios"] = serde_json::json!([{"id":"lookahead"}]);
        assert!(serde_json::from_value::<ResearchRequestEnvelope>(forbidden).is_err());
    }

    #[test]
    fn oos_temporal_attribution_is_research_work_without_user_selected_windows() {
        let wire = serde_json::json!({
            "schema":REQUEST_SCHEMA,
            "request_id":"oos_temporal_edge_01",
            "account":null,
            "operation":{
                "type":"research",
                "request":{
                    "action":"graph_grid_oos_temporal_attribution",
                    "idempotency_key":"oos_temporal_01",
                    "source":{"job_id":"a".repeat(64),"result_id":format!("sha256:{}","b".repeat(64))}
                }
            }
        });
        let envelope: ResearchRequestEnvelope = serde_json::from_value(wire.clone()).unwrap();
        let command = ResearchCommand::try_from(envelope).unwrap();
        assert_eq!(command.lane(), ResearchLane::Work);
        assert!(matches!(
            command,
            ResearchCommand::Research(ResearchRequest::GraphGridOosTemporalAttribution { .. })
        ));

        let mut forbidden = wire;
        forbidden["operation"]["request"]["segment_count"] = serde_json::json!(2);
        assert!(serde_json::from_value::<ResearchRequestEnvelope>(forbidden).is_err());
    }

    #[test]
    fn oos_multi_period_is_research_work_with_only_immutable_temporal_sources() {
        let wire = serde_json::json!({
            "schema":REQUEST_SCHEMA,
            "request_id":"oos_multi_edge_01",
            "account":null,
            "operation":{
                "type":"research",
                "request":{
                    "action":"graph_grid_oos_multi_period_robustness",
                    "idempotency_key":"oos_multi_01",
                    "sources":[
                        {"job_id":"a".repeat(64),"result_id":format!("sha256:{}","b".repeat(64))},
                        {"job_id":"c".repeat(64),"result_id":format!("sha256:{}","d".repeat(64))}
                    ]
                }
            }
        });
        let envelope: ResearchRequestEnvelope = serde_json::from_value(wire.clone()).unwrap();
        let command = ResearchCommand::try_from(envelope).unwrap();
        assert_eq!(command.lane(), ResearchLane::Work);
        assert!(matches!(
            command,
            ResearchCommand::Research(ResearchRequest::GraphGridOosMultiPeriodRobustness { .. })
        ));

        let mut forbidden = wire.clone();
        forbidden["operation"]["request"]["winner_id"] = serde_json::json!("oos_best");
        assert!(serde_json::from_value::<ResearchRequestEnvelope>(forbidden).is_err());
        let mut malformed = wire;
        malformed["operation"]["request"]["sources"][0]["job_id"] = serde_json::json!("bad");
        let envelope: ResearchRequestEnvelope = serde_json::from_value(malformed).unwrap();
        assert!(ResearchCommand::try_from(envelope).is_err());
    }

    #[test]
    fn graph_grid_anchor_transfer_is_research_work_with_only_immutable_refs() {
        let wire = serde_json::json!({
            "schema":REQUEST_SCHEMA,
            "request_id":"anchor_transfer_edge_01",
            "account":null,
            "operation":{
                "type":"research",
                "request":{
                    "action":"graph_grid_anchor_transfer",
                    "idempotency_key":"anchor_transfer_01",
                    "anchor":{"job_id":"a".repeat(64),"result_id":format!("sha256:{}","b".repeat(64))},
                    "targets":[
                        {"job_id":"c".repeat(64),"result_id":format!("sha256:{}","d".repeat(64))}
                    ]
                }
            }
        });
        let envelope: ResearchRequestEnvelope = serde_json::from_value(wire.clone()).unwrap();
        let command = ResearchCommand::try_from(envelope).unwrap();
        assert_eq!(command.lane(), ResearchLane::Work);
        assert!(matches!(
            command,
            ResearchCommand::Research(ResearchRequest::GraphGridAnchorTransfer { .. })
        ));

        let mut forbidden = wire.clone();
        forbidden["operation"]["request"]["target_selected_variant_id"] =
            serde_json::json!("retuned");
        assert!(serde_json::from_value::<ResearchRequestEnvelope>(forbidden).is_err());
        let mut duplicate = wire;
        duplicate["operation"]["request"]["targets"][0] =
            duplicate["operation"]["request"]["anchor"].clone();
        let envelope: ResearchRequestEnvelope = serde_json::from_value(duplicate).unwrap();
        assert!(ResearchCommand::try_from(envelope).is_err());
    }

    #[test]
    fn portfolio_anchor_transfer_is_work_with_frozen_anchor_and_only_pinned_spot_pairs() {
        const TF: u64 = 3_600_000;
        let pair = |start: u64, end: u64, first: char, second: char| {
            serde_json::json!({
                "primary":{"instrument":"BTC-USDT","timeframe_ms":TF,
                           "start_ms":start * TF,"end_ms":end * TF,
                           "artifact_id":format!("sha256:{}",first.to_string().repeat(64))},
                "secondary":{"instrument":"ETH-USDT","timeframe_ms":TF,
                             "start_ms":start * TF,"end_ms":end * TF,
                             "artifact_id":format!("sha256:{}",second.to_string().repeat(64))}
            })
        };
        let wire = serde_json::json!({
            "schema":REQUEST_SCHEMA,"request_id":"portfolio_transfer_edge_01","account":null,
            "operation":{"type":"research","request":{
                "action":"portfolio_anchor_transfer",
                "idempotency_key":"portfolio_transfer_01",
                "anchor":{"job_id":"a".repeat(64),
                          "result_id":format!("sha256:{}","b".repeat(64))},
                "targets":[pair(200,320,'c','d'),pair(320,375,'e','f')]
            }}
        });
        let envelope: ResearchRequestEnvelope = serde_json::from_value(wire.clone()).unwrap();
        let command = ResearchCommand::try_from(envelope).unwrap();
        assert_eq!(command.lane(), ResearchLane::Work);
        assert!(matches!(
            command,
            ResearchCommand::Research(ResearchRequest::PortfolioAnchorTransfer { .. })
        ));
        for (field, value) in [
            ("primary_graph", serde_json::json!({})),
            ("selected_id", serde_json::json!("target_best")),
            ("costs", serde_json::json!({"taker_fee_bps":0.0})),
            ("rules", serde_json::json!({"primary_lot_size":"0.1"})),
            ("data_mode", serde_json::json!("historical_observed")),
            ("trading_authority", serde_json::json!(true)),
        ] {
            let mut forbidden = wire.clone();
            forbidden["operation"]["request"][field] = value;
            assert!(
                serde_json::from_value::<ResearchRequestEnvelope>(forbidden).is_err(),
                "{field}"
            );
        }
        let mut nested = wire.clone();
        nested["operation"]["request"]["targets"][0]["primary"]["raw_url"] =
            serde_json::json!("https://untrusted.example");
        assert!(serde_json::from_value::<ResearchRequestEnvelope>(nested).is_err());

        let mut account = wire.clone();
        account["account"] = serde_json::json!("private");
        assert!(
            ResearchCommand::try_from(
                serde_json::from_value::<ResearchRequestEnvelope>(account).unwrap()
            )
            .is_err()
        );
        let mut bad_anchor = wire.clone();
        bad_anchor["operation"]["request"]["anchor"]["job_id"] = serde_json::json!("A".repeat(64));
        assert!(
            ResearchCommand::try_from(
                serde_json::from_value::<ResearchRequestEnvelope>(bad_anchor).unwrap()
            )
            .is_err()
        );
        let mut overlapping = wire;
        overlapping["operation"]["request"]["targets"][1]["primary"]["start_ms"] =
            serde_json::json!(319 * TF);
        overlapping["operation"]["request"]["targets"][1]["secondary"]["start_ms"] =
            serde_json::json!(319 * TF);
        assert!(
            ResearchCommand::try_from(
                serde_json::from_value::<ResearchRequestEnvelope>(overlapping).unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn portfolio_backtest_is_research_work_with_no_account_or_trade_authority() {
        let graph = serde_json::json!({
            "version":"okx.graph-signal/v1",
            "graph":{"version":"okx.market.composition/v1",
                     "steps":[{"id":"positive","op":"greater_than","input":"close","threshold":0.0}],
                     "result_steps":["positive"]},
            "signal_step":"positive", "target_if_true":1,"target_if_false":0,"missing":"hold"
        });
        let source = serde_json::json!({
            "schema":REQUEST_SCHEMA,"request_id":"portfolio_edge_request_01","account":null,
            "operation":{"type":"research","request":{
                "action":"portfolio_backtest","idempotency_key":"portfolio_request_01",
                "primary":{"instrument":"BTC-USDT","timeframe_ms":3_600_000,"start_ms":0,
                           "end_ms":72_000_000,"artifact_id":format!("sha256:{}", "a".repeat(64))},
                "secondary":{"instrument":"ETH-USDT","timeframe_ms":3_600_000,"start_ms":0,
                             "end_ms":72_000_000,"artifact_id":format!("sha256:{}", "b".repeat(64))},
                "primary_graph":graph,"secondary_graph":graph,
                "primary_weights":{"on_true_bps":4000,"on_false_bps":0},
                "secondary_weights":{"on_true_bps":3000,"on_false_bps":0},
                "rules":{"primary_lot_size":"0.0001","secondary_lot_size":"0.0001",
                         "min_notional_quote":"1"},
                "costs":{"maker_fee_bps":0.0,"taker_fee_bps":5.0,"slippage_bps":2.0,
                         "funding_mode":"zero_assumption"},
                "data_mode":"counterfactual"
            }}
        });
        let envelope: ResearchRequestEnvelope = serde_json::from_value(source.clone()).unwrap();
        let command = ResearchCommand::try_from(envelope).unwrap();
        assert_eq!(command.lane(), ResearchLane::Work);
        assert!(matches!(
            command,
            ResearchCommand::Research(ResearchRequest::PortfolioBacktest { .. })
        ));

        let mut account = source.clone();
        account["account"] = serde_json::json!("private");
        assert!(
            ResearchCommand::try_from(
                serde_json::from_value::<ResearchRequestEnvelope>(account).unwrap()
            )
            .is_err()
        );
        let mut unknown = source.clone();
        unknown["operation"]["request"]["execute"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ResearchRequestEnvelope>(unknown).is_err());
        let mut validation = source.clone();
        validation["operation"]["request"]["primary"]["end_ms"] =
            serde_json::json!(400_u64 * 3_600_000);
        validation["operation"]["request"]["secondary"]["end_ms"] =
            serde_json::json!(400_u64 * 3_600_000);
        validation["operation"]["request"]["validation"] = serde_json::json!({
            "kind":"expanding_walk_forward",
            "train_fraction_bps":7000,
            "folds":3,
            "candidates":[{
                "id":"balanced",
                "primary_weights":{"on_true_bps":5000,"on_false_bps":0},
                "secondary_weights":{"on_true_bps":4000,"on_false_bps":0}
            }]
        });
        let envelope: ResearchRequestEnvelope = serde_json::from_value(validation).unwrap();
        let command = ResearchCommand::try_from(envelope).unwrap();
        assert_eq!(command.lane(), ResearchLane::Work);
        assert!(matches!(
            command,
            ResearchCommand::Research(ResearchRequest::PortfolioBacktest {
                validation: Some(_),
                ..
            })
        ));
        let mut underfunded = source;
        underfunded["operation"]["request"]["secondary_weights"]["on_true_bps"] =
            serde_json::json!(7000);
        let envelope: ResearchRequestEnvelope = serde_json::from_value(underfunded).unwrap();
        assert!(ResearchCommand::try_from(envelope).is_err());
    }
}

impl TryFrom<ResearchRequestEnvelope> for ResearchCommand {
    type Error = String;

    fn try_from(envelope: ResearchRequestEnvelope) -> Result<Self, Self::Error> {
        if envelope.account.is_some() {
            return Err("RESEARCH_OPERATION_FORBIDDEN".into());
        }
        if !envelope.valid_envelope() {
            return Err("INVALID_RESEARCH_REQUEST".into());
        }
        let command = match envelope.operation {
            ResearchOperation::Market { request } if request.valid() => Self::Market(request),
            ResearchOperation::MarketCapabilities => Self::MarketCapabilities,
            ResearchOperation::EvaluateGraphSignal { request } => {
                if request.bars.len() > MAX_EDGE_GRAPH_CLOSED_BARS {
                    return Err("GRAPH_SIGNAL_EDGE_BARS_LIMIT".into());
                }
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
                    .unwrap_or(0);
                if !request.valid_at(now_ms) {
                    return Err("INVALID_GRAPH_SIGNAL_INPUT".into());
                }
                Self::EvaluateGraphSignal(request)
            }
            ResearchOperation::EvaluateCapturedGraphSignal { request } => {
                request.validate_structure()?;
                Self::EvaluateCapturedGraphSignal(request)
            }
            ResearchOperation::EvaluateCapturedNamedGraphSignal { request } => {
                Self::EvaluateCapturedNamedGraphSignal(request)
            }
            ResearchOperation::ReplayCapturedNamedGraphSignal { request } => {
                Self::ReplayCapturedNamedGraphSignal(request)
            }
            ResearchOperation::Research {
                request:
                    request @ (ResearchRequest::NamedGraphBacktest { .. }
                    | ResearchRequest::NamedGraphGrid { .. }
                    | ResearchRequest::NamedPortfolioBacktest { .. }),
            } => {
                request.validate_named_historical()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::GraphBacktest { .. },
            } => {
                request.validate_graph_backtest()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::PortfolioBacktest { .. },
            } => {
                request.validate_portfolio_backtest()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::PortfolioAnchorTransfer { .. },
            } => {
                request.validate_portfolio_anchor_transfer()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::GraphGrid { .. },
            } => {
                request.validate_graph_grid()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::GraphGridProof { .. },
            } => {
                request.validate_graph_grid_proof()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::GraphGridCostStress { .. },
            } => {
                request.validate_graph_grid_cost_stress()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::GraphGridOosCostStress { .. },
            } => {
                request.validate_graph_grid_oos_cost_stress()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::GraphGridOosTemporalAttribution { .. },
            } => {
                request.validate_graph_grid_oos_temporal_attribution()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::GraphGridOosMultiPeriodRobustness { .. },
            } => {
                request.validate_graph_grid_oos_multi_period_robustness()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::GraphGridAnchorTransfer { .. },
            } => {
                request.validate_graph_grid_anchor_transfer()?;
                Self::Research(request)
            }
            ResearchOperation::Research {
                request: request @ ResearchRequest::CompareResults { .. },
            } => {
                request.validate_compare_results()?;
                Self::Research(request)
            }
            ResearchOperation::Research { request } if request.valid() => Self::Research(request),
            ResearchOperation::PortfolioScenario { request } if request.valid() => {
                Self::PortfolioScenario(request)
            }
            ResearchOperation::Diagnostics { request } => {
                if request.account.is_some() || request.view.as_deref() != Some("research") {
                    return Err("RESEARCH_OPERATION_FORBIDDEN".into());
                }
                if !request.reference.as_ref().is_some_and(|v| {
                    (1..=128).contains(&v.len())
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':'))
                }) {
                    return Err("INVALID_RESEARCH_REQUEST".into());
                }
                Self::ExplainJob(request.reference)
            }
            ResearchOperation::MarketMicrostructure {
                instrument,
                size_contracts,
            } if valid_instrument(&instrument)
                && size_contracts.as_ref().is_none_or(|v| {
                    v.parse::<f64>()
                        .is_ok_and(|n| n.is_finite() && n > 0.0 && n <= 1_000_000.0)
                }) =>
            {
                Self::MarketMicrostructure {
                    instrument,
                    size_contracts,
                }
            }
            ResearchOperation::MarketOverview { instrument } if valid_instrument(&instrument) => {
                Self::MarketOverview { instrument }
            }
            ResearchOperation::FindInstruments {
                asset,
                settle_currency,
                instrument_type,
            } if valid_asset(&asset) && settle_currency.as_deref().is_none_or(valid_asset) => {
                Self::FindInstruments {
                    asset,
                    settle_currency,
                    instrument_type,
                }
            }
            ResearchOperation::Forbidden => return Err("RESEARCH_OPERATION_FORBIDDEN".into()),
            _ => return Err("INVALID_RESEARCH_REQUEST".into()),
        };
        Ok(command)
    }
}

#[cfg(test)]
mod public_graph_signal_tests {
    use super::*;
    use serde_json::{Value, json};

    fn graph_operation(bar_count: usize) -> Value {
        let bars = (0..bar_count)
            .map(|index| {
                json!({
                    "time_ms": (index as u64 + 1) * 60_000,
                    "open": 100.0, "high": 100.0, "low": 100.0,
                    "close": 100.0, "volume": 0.0
                })
            })
            .collect::<Vec<_>>();
        json!({
            "type": "evaluate_graph_signal",
            "request": {
                "schema": GraphSignalInput::SCHEMA,
                "strategy_id": "causal-rising",
                "strategy_version": "1",
                "instrument": "BTC-USDT-SWAP",
                "timeframe_ms": 60_000,
                "available_at_ms": (bar_count as u64 + 2) * 60_000,
                "spec": {
                    "version": crate::strategy_contract::GRAPH_SIGNAL_VERSION,
                    "graph": {
                        "version": "okx.market.composition/v1",
                        "steps": [
                            {"id":"return", "op":"returns_series", "input":"close"},
                            {"id":"buy", "op":"greater_than", "input":"return", "threshold":0.0}
                        ],
                        "result_steps": ["buy"]
                    },
                    "signal_step":"buy",
                    "target_if_true":1,
                    "target_if_false":0,
                    "missing":"hold"
                },
                "bars": bars
            }
        })
    }

    fn envelope(operation: Value) -> ResearchRequestEnvelope {
        serde_json::from_value(json!({
            "schema": REQUEST_SCHEMA,
            "request_id": "research_graph_edge_request_01",
            "account": null,
            "operation": operation
        }))
        .unwrap()
    }

    #[test]
    fn named_historical_mcp_fixtures_use_research_edge_and_ipc_work_lanes() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../cloudflare/okx-mcp/contracts/action-fixtures.json"
        ))
        .unwrap();
        for action in [
            "named_graph_backtest",
            "named_graph_grid",
            "named_portfolio_backtest",
        ] {
            let fixture = fixtures
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["tool"] == "research" && entry["action"] == action)
                .unwrap();
            let operation = json!({"type": "research", "request": fixture["positive"]});
            let command = ResearchCommand::try_from(envelope(operation.clone())).unwrap();
            assert_eq!(command.lane(), ResearchLane::Work);
            let ResearchCommand::Research(request) = command else {
                panic!("expected Research owner");
            };
            assert!(request.valid());
            let ipc: crate::research_ipc::ResearchCommand =
                serde_json::from_value(operation.clone()).unwrap();
            assert_eq!(ipc.lane(), ResearchLane::Work);
            let crate::research_ipc::ResearchCommand::Research { request: decoded } = ipc else {
                panic!("expected typed Research IPC");
            };
            assert_eq!(
                serde_json::to_value(decoded).unwrap(),
                serde_json::to_value(request).unwrap()
            );
            let mut account = json!({
                "schema": REQUEST_SCHEMA,
                "request_id": "named_historical_edge_01",
                "account": "private",
                "operation": operation
            });
            assert!(
                ResearchCommand::try_from(
                    serde_json::from_value::<ResearchRequestEnvelope>(account.clone()).unwrap()
                )
                .is_err()
            );
            account["account"] = Value::Null;
            for negative in fixture["negative"].as_array().unwrap() {
                // Duplicate effective parameter sets require the existing
                // native graph compiler, not a second Edge compiler.
                if action == "named_graph_grid"
                    && negative["recipe"]["variants"]
                        .as_array()
                        .is_some_and(|variants| variants.len() == 2)
                {
                    continue;
                }
                account["operation"]["request"] = negative.clone();
                if let Ok(decoded) =
                    serde_json::from_value::<ResearchRequestEnvelope>(account.clone())
                {
                    assert!(ResearchCommand::try_from(decoded).is_err(), "{action}");
                }
                if let Ok(crate::research_ipc::ResearchCommand::Research { request }) =
                    serde_json::from_value::<crate::research_ipc::ResearchCommand>(
                        account["operation"].clone(),
                    )
                {
                    assert!(!request.valid(), "{action}");
                }
            }
        }
    }

    #[test]
    fn captured_graph_route_accepts_only_bounded_source_requests() {
        let mut input = graph_operation(1)["request"].clone();
        let request = input.as_object_mut().unwrap();
        request.remove("bars");
        request.remove("available_at_ms");
        request.insert("schema".into(), json!(CapturedGraphSignalRequest::SCHEMA));
        request.insert("limit".into(), json!(1_000));
        let operation = json!({"type": "evaluate_captured_graph_signal", "request": input});
        let command = ResearchCommand::try_from(envelope(operation.clone())).unwrap();
        assert_eq!(command.lane(), ResearchLane::Work);
        assert!(matches!(
            command,
            ResearchCommand::EvaluateCapturedGraphSignal(_)
        ));

        let mut with_account = envelope(operation.clone());
        with_account.account = Some("private-account".into());
        assert_eq!(
            ResearchCommand::try_from(with_account).err().as_deref(),
            Some("RESEARCH_OPERATION_FORBIDDEN")
        );
        for (field, value) in [
            ("limit", json!(0)),
            ("limit", json!(1_001)),
            ("timeframe_ms", json!(1_000)),
            ("instrument", json!("BTC_USDT")),
            ("schema", json!(GraphSignalInput::SCHEMA)),
        ] {
            let mut malformed = operation.clone();
            malformed["request"][field] = value;
            assert!(
                ResearchCommand::try_from(envelope(malformed)).is_err(),
                "{field}"
            );
        }
        for (field, value) in [
            ("bars", json!([])),
            ("available_at_ms", json!(100)),
            ("acquired_at_ms", json!(100)),
            ("first_published_at_ms", json!(100)),
            ("account", json!("private-account")),
            ("order_id", json!("forbidden")),
        ] {
            let mut malformed = operation["request"].clone();
            malformed[field] = value;
            assert!(
                serde_json::from_value::<CapturedGraphSignalRequest>(malformed).is_err(),
                "{field}"
            );
        }
        let mut malformed_graph = operation.clone();
        malformed_graph["request"]["spec"]["target_if_true"] = json!(2);
        assert!(ResearchCommand::try_from(envelope(malformed_graph)).is_err());

        let mut unknown_operation_field = operation;
        unknown_operation_field["mutation"] = json!(true);
        assert!(serde_json::from_value::<ResearchOperation>(unknown_operation_field).is_err());
    }

    #[test]
    fn direct_graph_projection_stays_research_work_and_within_edge_budget() {
        for count in [1, 3, MAX_EDGE_GRAPH_CLOSED_BARS] {
            let operation = graph_operation(count);
            let frame = json!({
                "type": "request", "schema": SCHEMA,
                "session_id":"research_session_0123456789", "connection_generation":1,
                "request": {
                    "schema":REQUEST_SCHEMA, "request_id":"research_graph_edge_request_01",
                    "account":null, "operation":operation
                },
                "operator_governance":null
            });
            assert!(serde_json::to_vec(&frame).unwrap().len() <= FRAME_LIMIT);
            let command = ResearchCommand::try_from(envelope(operation)).unwrap();
            assert!(matches!(command, ResearchCommand::EvaluateGraphSignal(_)));
            assert_eq!(command.lane(), ResearchLane::Work);
        }
        assert_eq!(
            ResearchCommand::try_from(envelope(graph_operation(MAX_EDGE_GRAPH_CLOSED_BARS + 1)))
                .err()
                .as_deref(),
            Some("GRAPH_SIGNAL_EDGE_BARS_LIMIT")
        );
    }

    #[test]
    fn direct_graph_projection_rejects_finance_fields_and_invalid_causal_data() {
        let operation = graph_operation(3);
        let mut with_account = envelope(operation.clone());
        with_account.account = Some("private-account".into());
        assert_eq!(
            ResearchCommand::try_from(with_account).err().as_deref(),
            Some("RESEARCH_OPERATION_FORBIDDEN")
        );

        for (path, value) in [
            ("account", json!("private-account")),
            ("order_id", json!("order-forbidden")),
        ] {
            let mut forbidden = operation.clone();
            forbidden["request"][path] = value;
            assert!(
                serde_json::from_value::<ResearchRequestEnvelope>(json!({
                    "schema": REQUEST_SCHEMA,
                    "request_id": "research_graph_edge_request_01",
                    "operation": forbidden
                }))
                .is_err()
            );
        }

        let mut future = operation.clone();
        future["request"]["available_at_ms"] = json!(u64::MAX);
        assert_eq!(
            ResearchCommand::try_from(envelope(future)).err().as_deref(),
            Some("INVALID_GRAPH_SIGNAL_INPUT")
        );
        let mut lookahead = operation.clone();
        lookahead["request"]["bars"][2]["time_ms"] = json!(300_000);
        assert_eq!(
            ResearchCommand::try_from(envelope(lookahead))
                .err()
                .as_deref(),
            Some("INVALID_GRAPH_SIGNAL_INPUT")
        );
        let mut malformed_price = operation;
        malformed_price["request"]["bars"][0]["high"] = json!(50.0);
        assert_eq!(
            ResearchCommand::try_from(envelope(malformed_price))
                .err()
                .as_deref(),
            Some("INVALID_GRAPH_SIGNAL_INPUT")
        );
        assert_eq!(
            ResearchCommand::try_from(envelope(graph_operation(0)))
                .err()
                .as_deref(),
            Some("INVALID_GRAPH_SIGNAL_INPUT")
        );
    }
}

fn valid_instrument(value: &str) -> bool {
    (3..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn valid_asset(value: &str) -> bool {
    (2..=16).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutgoingFrame {
    HelloResearch {
        schema: String,
        runtime_id: String,
        connection_id: String,
        host_scope: String,
        contract: String,
        runtime_profile: &'static str,
        agent_pid: u32,
        agent_binary_sha256: String,
        agent_incarnation: String,
    },
    Ping {
        schema: String,
        session_id: String,
        connection_generation: u64,
        nonce: String,
    },
    Pong {
        schema: String,
        session_id: String,
        connection_generation: u64,
        nonce: String,
    },
    DeliveryAck {
        schema: String,
        session_id: String,
        connection_generation: u64,
        request_id: String,
    },
    Response {
        schema: String,
        session_id: String,
        connection_generation: u64,
        response: AgentResponse,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DataQuality {
    NotReady,
    Fresh,
    Stale,
    Degraded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentResponseStatus {
    Completed,
    Rejected,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentResponse {
    pub schema: String,
    pub request_id: String,
    pub status: AgentResponseStatus,
    pub generated_at: String,
    pub quality: DataQuality,
    pub result_schema: Option<String>,
    pub result: Option<serde_json::Value>,
    pub failure: Option<AgentFailure>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentFailure {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_diagnostic: Option<crate::strategy_contract::CompositionDiagnostic>,
}
