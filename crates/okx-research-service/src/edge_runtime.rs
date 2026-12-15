//! Independently authenticated, Research-owned Edge transport. This module has
//! no account store, exchange credentials, execution trait or Engine client.
//! Market views use bounded public WS and HTTP observations; analytic jobs use public GETs.
use crate::{
    analytics::{AnalyticsService, CapturedGraphRequest},
    independent_source::IndependentOkxPublicSource,
    ipc::portfolio_scenario_wire,
    producer::Producer,
    public_catalog, public_microstructure, public_overview, public_ws,
    source_api::PublicSourceClient,
};
use futures_util::{SinkExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use okx_research_protocol::{
    analytics::{ResearchCapabilitySection, ResearchRequest},
    edge::{
        AGENT_RESPONSE_SCHEMA_V1, AgentFailure, AgentResponse, AgentResponseStatus, DataQuality,
        FRAME_LIMIT, IncomingFrame, OutgoingFrame, PRODUCT_CONTRACT, ResearchCommand, SCHEMA,
    },
    named_graph::{
        MAX_ARGUMENTS, MAX_DEFINITIONS, MAX_NODES, MAX_PROJECTIONS,
        NamedCapturedGraphSignalEvidence, NamedCapturedGraphSignalOutcome,
        NamedCapturedGraphSignalReplayRequest, NamedCapturedGraphSignalRequest,
    },
    research_ipc::{
        CapturedGraphSignalEvidence, CapturedGraphSignalOutcome, CapturedGraphSignalRequest,
        CapturedGraphSourceKind, GraphSignalOutcome, GraphSignalReason, InvocationId, ResearchLane,
        ResearchScope, SignalSourceDigest,
    },
};
use okx_strategy_core::query_plan::CompositionAdmissionError;
use std::{
    collections::HashMap,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, MissedTickBehavior},
};
#[cfg(test)]
use tokio_tungstenite::connect_async;
use tokio_tungstenite::{
    WebSocketStream, connect_async_with_config,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::header::{AUTHORIZATION, HeaderValue},
        protocol::WebSocketConfig,
    },
};
use zeroize::Zeroizing;

const MAX_RESEARCH_IN_FLIGHT: usize = 6;
// Work cannot fill the slots reserved for cancel and read-only diagnostics.
// This is the same three-lane priority contract as Research's local IPC.
const MAX_RESEARCH_WORK_IN_FLIGHT: usize = 4;
const MAX_RESEARCH_OBSERVATION_IN_FLIGHT: usize = 1;
const MAX_RESEARCH_CRITICAL_IN_FLIGHT: usize = 1;
const REQUEST_DEADLINE: Duration = Duration::from_secs(80);
/// Direct graph projection is bounded independently of long-running Research jobs.
const GRAPH_SIGNAL_EDGE_DEADLINE: Duration = Duration::from_secs(10);
const EDGE_WRITE_DEADLINE: Duration = Duration::from_secs(10);
const STABLE_EDGE_SESSION: Duration = Duration::from_secs(60);
const RECONNECT_DELAYS_SECONDS: [u64; 5] = [1, 3, 10, 30, 60];
const SUPERVISOR_GATE: &[u8] = b"RESEARCH_HOST_JOB_ASSIGNED\n";

/// Keep startup retries bounded, but recover quickly after a healthy session.
/// Otherwise any one-off disconnect after days of uptime would inherit the
/// maximum retry delay from failures that happened before the last success.
fn reconnect_delay(failures: &mut usize, session_elapsed: Duration) -> Duration {
    if session_elapsed >= STABLE_EDGE_SESSION {
        *failures = 0;
    }
    let delay = RECONNECT_DELAYS_SECONDS[(*failures).min(RECONNECT_DELAYS_SECONDS.len() - 1)];
    *failures = (*failures)
        .saturating_add(1)
        .min(RECONNECT_DELAYS_SECONDS.len() - 1);
    Duration::from_secs(delay)
}

fn admit_edge_request(
    pending: &mut HashMap<String, ResearchLane>,
    id: &str,
    lane: ResearchLane,
) -> bool {
    let limit = match lane {
        ResearchLane::Work => MAX_RESEARCH_WORK_IN_FLIGHT,
        ResearchLane::Observation => MAX_RESEARCH_OBSERVATION_IN_FLIGHT,
        ResearchLane::Critical => MAX_RESEARCH_CRITICAL_IN_FLIGHT,
    };
    if pending.contains_key(id)
        || pending.len() >= MAX_RESEARCH_IN_FLIGHT
        || pending
            .values()
            .filter(|existing| **existing == lane)
            .count()
            >= limit
    {
        return false;
    }
    pending.insert(id.to_owned(), lane);
    true
}

/// Apply the protocol's 64 KiB budget at the WebSocket decoder, before
/// Tungstenite aggregates a fragmented message into a much larger allocation.
/// The default 64 MiB message/16 MiB frame limits are not Research budgets.
fn edge_websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(4 * 1024)
        .write_buffer_size(4 * 1024)
        .max_write_buffer_size(2 * FRAME_LIMIT)
        .max_message_size(Some(FRAME_LIMIT))
        .max_frame_size(Some(FRAME_LIMIT))
}

/// CONTROL assigns its Windows Job BEFORE releasing the Research child. This
/// prevents the child's narrower memory Job from racing with the host's Job
/// assignment. No bearer is accepted through this channel.
pub async fn await_supervisor_job() -> Result<(), String> {
    let mut input = tokio::io::stdin();
    supervisor_gate(&mut input, Duration::from_secs(10)).await
}

async fn supervisor_gate<R: tokio::io::AsyncRead + Unpin>(
    input: &mut R,
    deadline: Duration,
) -> Result<(), String> {
    use tokio::io::AsyncReadExt as _;
    let mut receipt = Zeroizing::new(Vec::new());
    tokio::time::timeout(deadline, input.take(129).read_to_end(&mut receipt))
        .await
        .map_err(|_| "RESEARCH_SUPERVISOR_ASSIGNMENT_TIMEOUT")?
        .map_err(|_| "RESEARCH_SUPERVISOR_ASSIGNMENT_INVALID")?;
    if receipt.as_slice() != SUPERVISOR_GATE {
        return Err("RESEARCH_SUPERVISOR_ASSIGNMENT_INVALID".into());
    }
    Ok(())
}

/// Inputs are supplied by the native process supervisor, never via CLI args,
/// argv, request payloads or public log messages.
pub struct EdgeRuntimeConfig {
    url: String,
    runtime_id: String,
    host_scope: String,
    incarnation: String,
    token: Zeroizing<String>,
}

impl EdgeRuntimeConfig {
    pub fn from_environment() -> Result<Self, String> {
        fn required(name: &str) -> Result<String, String> {
            std::env::var(name).map_err(|_| format!("{name}_UNAVAILABLE"))
        }
        // Research's installed Windows credential is distinct from the Engine
        // token and is not accepted through an inheritable process environment.
        #[cfg(windows)]
        let token = crate::edge_credentials::load()?;
        #[cfg(not(windows))]
        let token = Zeroizing::new(required("OKX_RESEARCH_BEARER_TOKEN")?);
        Self::new(
            required("OKX_RESEARCH_EDGE_WSS_URL")?,
            required("OKX_RESEARCH_RUNTIME_ID")?,
            required("OKX_RESEARCH_HOST_SCOPE")?,
            required("OKX_RESEARCH_INCAR")?,
            token,
        )
    }

    pub fn new(
        url: String,
        runtime_id: String,
        host_scope: String,
        incarnation: String,
        token: Zeroizing<String>,
    ) -> Result<Self, String> {
        if !url.starts_with("wss://")
            || url.contains('@')
            || url.contains('#')
            || url.len() > 2048
            || url.bytes().any(|b| b.is_ascii_control())
        {
            return Err("INVALID_RESEARCH_EDGE_WSS_URL".into());
        }
        // A Windows bearer loaded from Credential Manager may not be sent to
        // a caller-selected origin. CONTROL and Research share this immutable
        // installed Edge endpoint; alternative deployments require a reviewed
        // native release, never an environment-only URL substitution.
        #[cfg(windows)]
        if url != "wss://okx-cloudflare-mcp.okx-794.workers.dev/runtime" {
            return Err("RESEARCH_EDGE_ORIGIN_UNTRUSTED".into());
        }
        if runtime_id.is_empty()
            || runtime_id.len() > 64
            || !runtime_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("INVALID_RESEARCH_RUNTIME_ID".into());
        }
        if host_scope.len() != 64
            || !host_scope
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("INVALID_RESEARCH_HOST_SCOPE".into());
        }
        if incarnation.len() != 36
            || !incarnation.starts_with("ctl_")
            || !incarnation[4..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("INVALID_RESEARCH_INCARNATION".into());
        }
        if !crate::edge_credentials::valid_token(token.as_bytes()) {
            return Err("INVALID_RESEARCH_BEARER".into());
        }
        Ok(Self {
            url,
            runtime_id,
            host_scope,
            incarnation,
            token,
        })
    }

    fn hello(&self, producer: &Producer) -> OutgoingFrame {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).expect("RESEARCH_RANDOM_UNAVAILABLE");
        OutgoingFrame::HelloResearch {
            schema: SCHEMA.into(),
            runtime_id: self.runtime_id.clone(),
            connection_id: format!("research_{:032x}", u128::from_le_bytes(random)),
            host_scope: self.host_scope.clone(),
            contract: PRODUCT_CONTRACT.into(),
            runtime_profile: "research",
            agent_pid: std::process::id(),
            agent_binary_sha256: producer.binary_sha256().into(),
            agent_incarnation: self.incarnation.clone(),
        }
    }
}

/// Run without an Agent/Engine process, account credentials, or financial DB.
/// The research catalog is locked to the separately provided scope and root.
pub async fn run(
    root: PathBuf,
    scope: ResearchScope,
    existing_catalog: bool,
    compiled_source: crate::producer::CompiledSource,
) -> Result<(), String> {
    let config = EdgeRuntimeConfig::from_environment()?;
    let source = Arc::new(IndependentOkxPublicSource::new()?);
    let producer = Producer::current_with_source(compiled_source)?;
    let constructor = if existing_catalog {
        AnalyticsService::new_existing_scoped_with_producer
    } else {
        AnalyticsService::new_scoped_with_producer
    };
    let service = constructor(
        root,
        PublicSourceClient::new(source.clone()),
        &scope,
        producer.clone(),
    )?;
    let mut retries = 0usize;
    loop {
        let session_started = Instant::now();
        if let Err(code) = session(&config, &producer, &service, &source).await {
            // Error codes contain no secret, request body, URL or market data.
            tracing::warn!(reason = code, "research-only WSS disconnected");
        }
        tokio::time::sleep(reconnect_delay(&mut retries, session_started.elapsed())).await;
    }
}

fn parse_frame(message: Message) -> Result<Option<IncomingFrame>, String> {
    match message {
        Message::Text(json) => {
            if json.len() > FRAME_LIMIT {
                return Err("RESEARCH_EDGE_FRAME_OVERSIZED".into());
            }
            let frame: IncomingFrame =
                serde_json::from_str(&json).map_err(|_| "INVALID_RESEARCH_EDGE_FRAME")?;
            frame
                .validate_incoming_envelope()
                .map_err(|_| "INVALID_RESEARCH_EDGE_ENVELOPE")?;
            Ok(Some(frame))
        }
        Message::Ping(_) | Message::Pong(_) => Ok(None),
        _ => Err("RESEARCH_EDGE_NON_TEXT_FRAME".into()),
    }
}

fn research_session_binding(
    frame: &IncomingFrame,
    session: &str,
    generation: u64,
) -> Result<(), String> {
    let (received_session, received_generation) = match frame {
        IncomingFrame::Ping {
            session_id,
            connection_generation,
            ..
        }
        | IncomingFrame::Pong {
            session_id,
            connection_generation,
            ..
        }
        | IncomingFrame::Request {
            session_id,
            connection_generation,
            ..
        } => (session_id, *connection_generation),
        _ => return Err("RESEARCH_EDGE_FRAME_FORBIDDEN".into()),
    };
    if received_session == session && received_generation == generation {
        Ok(())
    } else {
        Err("RESEARCH_EDGE_GENERATION_MISMATCH".into())
    }
}

/// Serde writes into this capped buffer incrementally. A giant result is
/// rejected before another unbounded JSON String/Vec copy can be allocated.
struct BoundedFrameWriter {
    bytes: Vec<u8>,
    oversized: bool,
}

impl BoundedFrameWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            oversized: false,
        }
    }
}

impl Write for BoundedFrameWriter {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if input.len() > FRAME_LIMIT.saturating_sub(self.bytes.len()) {
            self.oversized = true;
            return Err(io::Error::other("RESEARCH_EDGE_RESPONSE_OVERSIZED"));
        }
        self.bytes.extend_from_slice(input);
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode_frame(frame: &OutgoingFrame) -> Result<String, String> {
    let mut writer = BoundedFrameWriter::new();
    if serde_json::to_writer(&mut writer, frame).is_err() {
        return Err(if writer.oversized {
            "RESEARCH_EDGE_RESPONSE_OVERSIZED"
        } else {
            "RESEARCH_EDGE_ENCODE_FAILED"
        }
        .into());
    }
    String::from_utf8(writer.bytes).map_err(|_| "RESEARCH_EDGE_ENCODE_FAILED".into())
}

async fn send_encoded<S>(socket: &mut S, json: String, deadline: Duration) -> Result<(), String>
where
    S: futures_util::Sink<Message> + Unpin,
{
    tokio::time::timeout(deadline, socket.send(Message::Text(json.into())))
        .await
        .map_err(|_| "RESEARCH_EDGE_WRITE_TIMEOUT")?
        .map_err(|_| "RESEARCH_EDGE_WRITE_FAILED".into())
}

async fn send<S>(socket: &mut S, frame: OutgoingFrame) -> Result<(), String>
where
    S: futures_util::Sink<Message> + Unpin,
{
    send_encoded(socket, encode_frame(&frame)?, EDGE_WRITE_DEADLINE).await
}

/// An oversized result becomes one bounded failure envelope on the SAME
/// Research session; encoding never allocates the unbounded result twice.
fn encode_result_response(
    session_id: &str,
    connection_generation: u64,
    id: &str,
    result: AgentResponse,
) -> Result<String, String> {
    let response = OutgoingFrame::Response {
        schema: SCHEMA.into(),
        session_id: session_id.into(),
        connection_generation,
        response: result,
    };
    match encode_frame(&response) {
        Ok(json) => Ok(json),
        Err(reason) if reason == "RESEARCH_EDGE_RESPONSE_OVERSIZED" => {
            encode_frame(&OutgoingFrame::Response {
                schema: SCHEMA.into(),
                session_id: session_id.into(),
                connection_generation,
                response: response_for(id, Err("RESEARCH_RESULT_TOO_LARGE".into())),
            })
        }
        Err(reason) => Err(reason),
    }
}

/// Verify the actual serialized response frame, rather than a guessed
/// payload quota or reserved envelope size, for finite catalogue tests.
#[cfg(test)]
pub(crate) fn assert_catalog_fits_transport(catalogue: &serde_json::Value) {
    let id = "r".repeat(128);
    let frame = OutgoingFrame::Response {
        schema: SCHEMA.into(),
        session_id: "s".repeat(128),
        connection_generation: u64::MAX,
        response: response_for(&id, Ok(catalogue.clone())),
    };
    let encoded = encode_frame(&frame).expect("complete catalogue fits native Edge frame");
    assert!(encoded.len() <= FRAME_LIMIT);
    let decoded: serde_json::Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded["response"]["status"], "completed");
    assert_eq!(&decoded["response"]["result"], catalogue);
}

async fn session(
    config: &EdgeRuntimeConfig,
    producer: &Producer,
    service: &AnalyticsService,
    public_data: &Arc<IndependentOkxPublicSource>,
) -> Result<(), String> {
    let mut request = config
        .url
        .clone()
        .into_client_request()
        .map_err(|_| "INVALID_RESEARCH_EDGE_WSS_URL")?;
    let header = Zeroizing::new(format!("Bearer {}", config.token.as_str()));
    request.headers_mut().insert(
        AUTHORIZATION,
        HeaderValue::from_str(&header).map_err(|_| "INVALID_RESEARCH_BEARER")?,
    );
    let (socket, _) = tokio::time::timeout(
        Duration::from_secs(15),
        connect_async_with_config(request, Some(edge_websocket_config()), false),
    )
    .await
    .map_err(|_| "RESEARCH_EDGE_CONNECT_TIMEOUT")?
    .map_err(|_| "RESEARCH_EDGE_CONNECT_FAILED")?;
    run_session(socket, config.hello(producer), service, public_data).await
}

async fn run_session<S: AsyncRead + AsyncWrite + Unpin>(
    socket: WebSocketStream<S>,
    hello: OutgoingFrame,
    service: &AnalyticsService,
    public_data: &Arc<IndependentOkxPublicSource>,
) -> Result<(), String> {
    let (mut sink, mut source) = socket.split();
    send(&mut sink, hello).await?;
    let ack = tokio::time::timeout(Duration::from_secs(5), source.next())
        .await
        .map_err(|_| "RESEARCH_HELLO_TIMEOUT")?
        .ok_or("RESEARCH_HELLO_CLOSED")?
        .map_err(|_| "RESEARCH_EDGE_READ_FAILED")?;
    let Some(IncomingFrame::HelloAck {
        session_id,
        connection_generation,
        ..
    }) = parse_frame(ack)?
    else {
        return Err("RESEARCH_HELLO_ACK_REQUIRED".into());
    };

    let mut requests: FuturesUnordered<BoxFuture<'static, (String, AgentResponse)>> =
        FuturesUnordered::new();
    let mut pending = HashMap::<String, ResearchLane>::new();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_seen = Instant::now();
    loop {
        tokio::select! {
            _ = heartbeat.tick() => {
                if last_seen.elapsed() > Duration::from_secs(40) {
                    return Err("RESEARCH_EDGE_HEARTBEAT_TIMEOUT".into());
                }
                let mut random = [0u8;16];
                getrandom::fill(&mut random).map_err(|_| "RESEARCH_RANDOM_UNAVAILABLE")?;
                send(&mut sink, OutgoingFrame::Ping {
                    schema: SCHEMA.into(), session_id: session_id.clone(), connection_generation,
                    nonce: format!("research_ping_{:032x}", u128::from_le_bytes(random)),
                }).await?;
            },
            Some((id, result)) = requests.next(), if !requests.is_empty() => {
                pending.remove(&id);
                let json = encode_result_response(&session_id, connection_generation, &id, result)?;
                send_encoded(&mut sink, json, EDGE_WRITE_DEADLINE).await?;
            },
            next = source.next() => {
                let message = next.ok_or("RESEARCH_EDGE_CLOSED")?
                    .map_err(|_| "RESEARCH_EDGE_READ_FAILED")?;
                let Some(frame) = parse_frame(message)? else {continue};
                research_session_binding(&frame, &session_id, connection_generation)?;
                last_seen = Instant::now();
                match frame {
                    IncomingFrame::Ping { nonce, .. } => {
                        send(&mut sink, OutgoingFrame::Pong {
                            schema: SCHEMA.into(), session_id: session_id.clone(),
                            connection_generation, nonce,
                        }).await?;
                    },
                    IncomingFrame::Pong { .. } => {},
                    IncomingFrame::Request { request, operator_governance, .. } => {
                        let id = request.request_id.clone();
                        // An acknowledged request can be terminally rejected; it never
                        // receives a financial owner, even on a malformed operation.
                        send(&mut sink, OutgoingFrame::DeliveryAck {
                            schema: SCHEMA.into(), session_id: session_id.clone(),
                            connection_generation, request_id: id.clone(),
                        }).await?;
                        if pending.contains_key(&id) {
                            continue;
                        }
                        let command = if operator_governance.is_some() {
                            Err("RESEARCH_OPERATION_FORBIDDEN".to_owned())
                        } else {
                            ResearchCommand::try_from(*request)
                        };
                        let command = match command {
                            Ok(command) => command,
                            Err(reason) => {
                                send(&mut sink, OutgoingFrame::Response {
                                    schema: SCHEMA.into(), session_id: session_id.clone(), connection_generation,
                                    response: rejected(&id, &reason),
                                }).await?;
                                continue;
                            }
                        };
                        if !admit_edge_request(&mut pending, &id, command.lane()) {
                            send(&mut sink, OutgoingFrame::Response {
                                schema: SCHEMA.into(), session_id: session_id.clone(), connection_generation,
                                response: rejected(&id, "RESEARCH_QUEUE_FULL"),
                            }).await?;
                        } else {
                            let executor = service.clone();
                            let public_data = public_data.clone();
                            let graph_signal =
                                matches!(&command, ResearchCommand::EvaluateGraphSignal(_));
                            let captured_graph_signal =
                                matches!(&command,
                                    ResearchCommand::EvaluateCapturedGraphSignal(_)
                                        | ResearchCommand::EvaluateCapturedNamedGraphSignal(_)
                                );
                            let captured_graph_replay =
                                matches!(&command, ResearchCommand::ReplayCapturedNamedGraphSignal(_));
                            requests.push(Box::pin(async move {
                                // Multi-page verified capture shares the existing Research work
                                // deadline, including public GET admission, HTTP, and CPU queue.
                                let result = tokio::time::timeout(
                                    REQUEST_DEADLINE,
                                    dispatch_with_invocation(&executor, &public_data, &id, command)
                                ).await.unwrap_or_else(|_| Err("RESEARCH_REQUEST_TIMEOUT".into()));
                                let response = if graph_signal {
                                    response_for_graph_signal(&id, result.map_err(Into::into))
                                } else if captured_graph_signal {
                                    response_for_captured_graph_signal(&id, result.map_err(Into::into))
                                } else if captured_graph_replay {
                                    let mut response = response_for_captured_graph_signal(&id, result.map_err(Into::into));
                                    if response.quality == DataQuality::Fresh {
                                        response.quality = DataQuality::Stale;
                                    }
                                    response
                                } else {
                                    response_for_admission(&id, result)
                                };
                                (id.clone(), response)
                            }));
                        }
                    },
                    IncomingFrame::HelloAck { .. } => unreachable!("session binding rejects late hello ACK"),
                }
            },
        }
    }
}

/// The Edge request identity is also the durable Research job origin. An IPC
/// invocation and an Edge invocation share the same bounded task-local scope;
/// neither creates a finance permission, a new database or an extra process.
async fn dispatch_with_invocation(
    service: &AnalyticsService,
    public_data: &IndependentOkxPublicSource,
    request_id: &str,
    command: ResearchCommand,
) -> Result<serde_json::Value, CompositionAdmissionError> {
    let invocation = InvocationId::new(request_id.to_owned()).map_err(str::to_owned)?;
    crate::invocation::scope(Some(invocation), async {
        match command {
            ResearchCommand::Research(request) => dispatch_research(service, request).await,
            other => dispatch(service, public_data, other)
                .await
                .map_err(Into::into),
        }
    })
    .await
}

async fn dispatch_research(
    service: &AnalyticsService,
    request: ResearchRequest,
) -> Result<serde_json::Value, CompositionAdmissionError> {
    let overview = matches!(
        &request,
        ResearchRequest::Capabilities {
            section: Some(ResearchCapabilitySection::Overview)
        }
    );
    let mut result = service.research_typed(request).await?;
    if overview {
        result["synchronous_reads"] = captured_graph_capability();
    }
    Ok(result)
}

async fn dispatch(
    service: &AnalyticsService,
    public_data: &IndependentOkxPublicSource,
    command: ResearchCommand,
) -> Result<serde_json::Value, String> {
    match command {
        ResearchCommand::Market(request) => service.market_standalone(request, public_data).await,
        ResearchCommand::MarketCapabilities => Ok(service.market_capabilities()),
        ResearchCommand::Research(request) => dispatch_research(service, request)
            .await
            .map_err(Into::into),
        ResearchCommand::EvaluateCapturedGraphSignal(request) => {
            evaluate_captured_graph(service, request).await
        }
        ResearchCommand::EvaluateCapturedNamedGraphSignal(request) => {
            named_graph_response(service.evaluate_captured_named_graph_signal(request).await)
        }
        ResearchCommand::ReplayCapturedNamedGraphSignal(request) => {
            named_graph_response(service.replay_captured_named_graph_signal(request).await)
        }
        ResearchCommand::EvaluateGraphSignal(request) => {
            let origin = crate::invocation::current();
            let request_id = origin
                .as_ref()
                .map(InvocationId::as_str)
                .unwrap_or("unscoped");
            let outcome = match tokio::time::timeout(
                GRAPH_SIGNAL_EDGE_DEADLINE,
                // Preserve the bounded (<=256 bars) immutable request for an
                // independent identity/timing check of the Research receipt.
                service.evaluate_graph_signal(request.clone()),
            )
            .await
            {
                Ok(result) => result?,
                Err(_) => {
                    tracing::warn!(
                        request_id,
                        reason_code = "GRAPH_SIGNAL_EDGE_TIMEOUT",
                        "Research graph projection timed out"
                    );
                    return Err("GRAPH_SIGNAL_EDGE_TIMEOUT".into());
                }
            };
            if let Err(code) = validate_graph_signal_binding(&request, &outcome) {
                tracing::warn!(
                    request_id,
                    reason_code = code,
                    "Research graph proposal identity mismatch"
                );
                return Err(code.into());
            }
            match &outcome {
                GraphSignalOutcome::Proposal(_) => {
                    tracing::info!(
                        request_id,
                        outcome = "proposal",
                        "Research graph projection completed"
                    );
                }
                GraphSignalOutcome::Unknown(diagnostic) => {
                    tracing::info!(
                        request_id,
                        outcome = "unknown",
                        reason_code = graph_signal_reason_code(diagnostic.reason),
                        "Research graph projection unknown"
                    );
                }
                GraphSignalOutcome::Error(diagnostic) => {
                    tracing::warn!(
                        request_id,
                        outcome = "error",
                        reason_code = graph_signal_reason_code(diagnostic.reason),
                        composition_diagnostic = ?diagnostic.composition_diagnostic,
                        "Research graph projection failed"
                    );
                }
            }
            // JSON appears only at the public Edge serialization boundary.
            serde_json::to_value(outcome)
                .map_err(|_| "RESEARCH_GRAPH_RESULT_SERIALIZE_FAILED".into())
        }
        ResearchCommand::PortfolioScenario(request) => portfolio_scenario_wire(&request),
        ResearchCommand::ExplainJob(reference) => {
            let id = reference
                .as_deref()
                .ok_or("RESEARCH_DIAGNOSTICS_REFERENCE_REQUIRED")?;
            // The old deployment projection described a child observed by
            // Engine. It cannot be reused for an unsupervised Research process.
            if id == "deployment" {
                return Err("RESEARCH_DEPLOYMENT_NOT_SUPERVISED".into());
            }
            if let Some(origin) = id.strip_prefix("request:") {
                // Reject invalid/empty caller-provided origins before looking
                // through the bounded Research projection. No SQL or Engine.
                InvocationId::new(origin.to_owned())
                    .map_err(|_| "INVALID_RESEARCH_REQUEST_REFERENCE")?;
                return Ok(service.diagnostic_request(origin));
            }
            if id.len() != 64
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err("INVALID_JOB_REFERENCE".into());
            }
            Ok(service.diagnostic_job(id))
        }
        ResearchCommand::FindInstruments {
            asset,
            settle_currency,
            instrument_type,
        } => {
            public_catalog::find_instruments(
                public_data,
                &asset,
                settle_currency.as_deref(),
                instrument_type,
            )
            .await
        }
        ResearchCommand::MarketOverview { instrument } => {
            public_overview::market_overview(public_data, &instrument).await
        }
        ResearchCommand::MarketMicrostructure {
            instrument,
            size_contracts,
        } => {
            let size = size_contracts.as_deref();
            public_microstructure::validate_request(&instrument, size)?;
            match public_ws::capture(public_data, &instrument).await {
                Ok(snapshot) => public_microstructure::websocket_microstructure(&snapshot, size),
                Err(reason) => {
                    let mut result = public_microstructure::market_microstructure(
                        public_data,
                        &instrument,
                        size,
                    )
                    .await?;
                    result["public_ws_quality"] = serde_json::json!({"reason_code":reason});
                    Ok(result)
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) async fn dispatch_research_for_test(
    service: &AnalyticsService,
    request: okx_research_protocol::analytics::ResearchRequest,
) -> Result<serde_json::Value, String> {
    let source = IndependentOkxPublicSource::new()?;
    dispatch(service, &source, ResearchCommand::Research(request)).await
}

#[cfg(test)]
#[test]
fn saturated_research_work_cannot_starve_cancel_or_explain() {
    let work = ResearchCommand::Research(
        okx_research_protocol::analytics::ResearchRequest::Benchmark {
            idempotency_key: "work".into(),
        },
    );
    let explain = ResearchCommand::ExplainJob(Some("job".into()));
    let cancel =
        ResearchCommand::Research(okx_research_protocol::analytics::ResearchRequest::Cancel {
            job_id: "job".into(),
            idempotency_key: "cancel".into(),
        });
    let mut pending = HashMap::new();
    for index in 0..MAX_RESEARCH_WORK_IN_FLIGHT {
        assert!(admit_edge_request(
            &mut pending,
            &format!("work_{index}"),
            work.lane()
        ));
    }
    assert!(!admit_edge_request(
        &mut pending,
        "work_overflow",
        work.lane()
    ));
    assert!(admit_edge_request(&mut pending, "explain", explain.lane()));
    assert!(admit_edge_request(&mut pending, "cancel", cancel.lane()));
    assert_eq!(pending.len(), MAX_RESEARCH_IN_FLIGHT);
    assert!(!admit_edge_request(
        &mut pending,
        "second_cancel",
        cancel.lane()
    ));
    assert!(!admit_edge_request(
        &mut pending,
        "second_explain",
        explain.lane()
    ));
    pending.remove("work_0");
    assert!(admit_edge_request(&mut pending, "new_work", work.lane()));
    pending.remove("cancel");
    assert!(admit_edge_request(
        &mut pending,
        "new_cancel",
        cancel.lane()
    ));
    // A repeated id cannot count as another in-flight request.
    assert!(!admit_edge_request(
        &mut pending,
        "new_cancel",
        cancel.lane()
    ));
    pending.clear();
    for index in 0..MAX_RESEARCH_WORK_IN_FLIGHT {
        assert!(admit_edge_request(
            &mut pending,
            &format!("other_work_{index}"),
            work.lane()
        ));
    }
    // Reversing priority arrival does not let cancel consume explain's slot.
    assert!(admit_edge_request(
        &mut pending,
        "cancel_first",
        cancel.lane()
    ));
    assert!(admit_edge_request(
        &mut pending,
        "explain_last",
        explain.lane()
    ));
    assert_eq!(pending.len(), MAX_RESEARCH_IN_FLIGHT);
}

/// Public graph-rejection details are a closed, bounded subset of Research's
/// compiler errors. All other errors remain opaque at the Edge boundary.
fn graph_preflight_detail(reason: &str) -> Option<(&str, &str)> {
    let details = reason.strip_prefix("GRAPH_OPERATOR_NOT_INCREMENTAL:")?;
    let (step_id, operator) = details.split_once(':')?;
    if step_id.is_empty()
        || step_id.len() > 32
        || !step_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        || !matches!(
            operator,
            "rolling_pearson" | "rolling_stddev" | "rolling_zscore"
        )
    {
        return None;
    }
    Some((step_id, operator))
}

/// Project only field paths from the bounded Rust admission/compiler contract.
/// The public message never contains a source name, raw value or native error.
fn graph_field_failure(reason: &str) -> Option<(&str, &str)> {
    let (path, detail) = reason.split_once(':')?;
    let code = detail.split(':').next()?;
    if path.len() > 128
        || (detail.contains(':') && !path.starts_with("composition.steps["))
        || !path.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'[' | b']')
        })
        || !(path.starts_with("graph_signal.")
            || path == "graph_signal"
            || path.starts_with("research.graph_backtest.")
            || path.starts_with("composition.steps[")
            || path == "composition"
            || path == "composition.version"
            || path == "composition.steps"
            || path == "composition.result_steps")
        || !matches!(
            code,
            "UNSUPPORTED"
                | "INVALID"
                | "INVALID_COUNT"
                | "COUNT_LIMIT"
                | "INVALID_ID"
                | "INVALID_REFERENCE"
                | "INVALID_LENGTH"
                | "INVALID_POSITION"
                | "INVALID_TARGET_POSITION"
                | "DUPLICATE"
                | "UNPROJECTED"
                | "UNPROJECTED_SIGNAL"
                | "UNKNOWN_SIGNAL_STEP"
                | "OUT_OF_RANGE"
                | "NONFINITE"
                | "FORWARD_LABEL_FORBIDDEN"
                | "SOURCE_UNAVAILABLE"
                | "UNIT_MISMATCH"
                | "SIGNAL_MUST_BE_BOOLEAN_OR_EVENT"
                | "UNKNOWN_OR_FORWARD_STEP"
                | "DEPTH_LIMIT"
                | "REQUIRED"
                | "UNEXPECTED"
                | "CELLS_LIMIT"
                | "CELLS_OVERFLOW"
                | "RESOURCE_LIMIT"
                | "INSUFFICIENT_BARS_FOR_WARMUP"
        )
    {
        return None;
    }
    Some((path, code))
}

fn validate_graph_signal_binding(
    input: &okx_research_protocol::research_ipc::GraphSignalInput,
    outcome: &GraphSignalOutcome,
) -> Result<(), &'static str> {
    if matches!(outcome, GraphSignalOutcome::Proposal(proposal) if !proposal.matches_input(input)) {
        return Err("GRAPH_SIGNAL_PROPOSAL_BINDING_MISMATCH");
    }
    Ok(())
}

fn captured_graph_capability() -> serde_json::Value {
    serde_json::json!({
        "evaluate_captured_graph_signal": {
            "request_schema": CapturedGraphSignalRequest::SCHEMA,
            "evidence_schema": CapturedGraphSignalEvidence::SCHEMA,
            "source_kind": CapturedGraphSourceKind::VerifiedResearchCapture,
            "available_at": "research_capture",
            "first_venue_publication_verified": false,
            "limit": {"min": 1, "max": CapturedGraphSignalRequest::MAX_CLOSED_BARS},
            "timeframes_ms": CapturedGraphSignalRequest::TIMEFRAMES_MS,
            "window": {"up_to_100": "bounded_recent_capture_closed_bars",
                       "above_100": "complete_contiguous_closed_window"},
            "trading_authority": false,
        },
        "evaluate_captured_named_graph_signal": {
            "request_schema": NamedCapturedGraphSignalRequest::SCHEMA,
            "evidence_schema": NamedCapturedGraphSignalEvidence::SCHEMA,
            "source_kind": CapturedGraphSourceKind::VerifiedResearchCapture,
            "available_at": "research_capture",
            "first_venue_publication_verified": false,
            "limit": {"min": 1, "max": CapturedGraphSignalRequest::MAX_CLOSED_BARS},
            "timeframes_ms": CapturedGraphSignalRequest::TIMEFRAMES_MS,
            "definition_identity": "snapshot_content_sha256",
            "max_definitions": MAX_DEFINITIONS,
            "max_nodes": MAX_NODES,
            "max_arguments": MAX_ARGUMENTS,
            "max_projections": MAX_PROJECTIONS,
            "trading_authority": false,
        },
        "replay_captured_named_graph_signal": {
            "request_schema": NamedCapturedGraphSignalReplayRequest::SCHEMA,
            "evidence_schema": NamedCapturedGraphSignalEvidence::SCHEMA,
            "source_kind": "immutable_capture_artifact",
            "available_at": "original_research_capture",
            "trading_authority": false,
        }
    })
}

fn named_graph_response(
    outcome: NamedCapturedGraphSignalOutcome,
) -> Result<serde_json::Value, String> {
    let origin = crate::invocation::current();
    let request_id = origin
        .as_ref()
        .map(InvocationId::as_str)
        .unwrap_or("unscoped");
    match &outcome {
        NamedCapturedGraphSignalOutcome::Proposal(_) => {
            tracing::info!(
                request_id,
                outcome = "proposal",
                "Research named graph completed"
            );
        }
        NamedCapturedGraphSignalOutcome::Unknown(diagnostic) => {
            tracing::info!(
                request_id,
                outcome = "unknown",
                reason_code = graph_signal_reason_code(diagnostic.reason),
                "Research named graph unknown"
            );
        }
        NamedCapturedGraphSignalOutcome::Error(diagnostic) => {
            tracing::warn!(
                request_id,
                outcome = "error",
                reason_code = graph_signal_reason_code(diagnostic.reason),
                detail = diagnostic.detail.as_deref().unwrap_or_default(),
                composition_diagnostic = ?diagnostic.composition_diagnostic,
                "Research named graph failed"
            );
        }
    }
    serde_json::to_value(outcome).map_err(|_| "RESEARCH_NAMED_GRAPH_RESULT_SERIALIZE_FAILED".into())
}

async fn evaluate_captured_graph(
    service: &AnalyticsService,
    request: CapturedGraphSignalRequest,
) -> Result<serde_json::Value, String> {
    let admitted_at_ms = jiff::Timestamp::now().as_millisecond().max(0) as u64;
    let input = CapturedGraphRequest {
        strategy_id: request.strategy_id.clone(),
        strategy_version: request.strategy_version.clone(),
        instrument: request.instrument.clone(),
        timeframe_ms: request.timeframe_ms,
        limit: request.limit,
        spec: request.spec.clone(),
    };
    let origin = crate::invocation::current();
    let request_id = origin
        .as_ref()
        .map(InvocationId::as_str)
        .unwrap_or("unscoped");
    let outcome = match service.evaluate_captured_graph_signal(input).await? {
        GraphSignalOutcome::Proposal(proposal) => {
            let evidence = CapturedGraphSignalEvidence {
                schema: CapturedGraphSignalEvidence::SCHEMA.into(),
                source_kind: CapturedGraphSourceKind::VerifiedResearchCapture,
                proposal,
            };
            if let Err(code) = validate_captured_graph_binding(&request, &evidence, admitted_at_ms)
            {
                tracing::warn!(
                    request_id,
                    reason_code = code,
                    "Research captured graph evidence mismatch"
                );
                return Err(code.into());
            }
            tracing::info!(
                request_id,
                outcome = "proposal",
                "Research captured graph completed"
            );
            CapturedGraphSignalOutcome::Proposal(Box::new(evidence))
        }
        GraphSignalOutcome::Unknown(diagnostic) => {
            tracing::info!(
                request_id,
                outcome = "unknown",
                reason_code = graph_signal_reason_code(diagnostic.reason),
                "Research captured graph unknown"
            );
            CapturedGraphSignalOutcome::Unknown(diagnostic)
        }
        GraphSignalOutcome::Error(diagnostic) => {
            tracing::warn!(
                request_id,
                outcome = "error",
                reason_code = graph_signal_reason_code(diagnostic.reason),
                composition_diagnostic = ?diagnostic.composition_diagnostic,
                "Research captured graph failed"
            );
            CapturedGraphSignalOutcome::Error(diagnostic)
        }
    };
    serde_json::to_value(outcome)
        .map_err(|_| "RESEARCH_CAPTURED_GRAPH_RESULT_SERIALIZE_FAILED".into())
}

fn validate_captured_graph_binding(
    request: &CapturedGraphSignalRequest,
    evidence: &CapturedGraphSignalEvidence,
    admitted_at_ms: u64,
) -> Result<(), &'static str> {
    const MISMATCH: &str = "RESEARCH_CAPTURED_GRAPH_BINDING_MISMATCH";
    let graph_hash = okx_research::canonical_sha256(&request.spec).map_err(|_| MISMATCH)?;
    let expected =
        SignalSourceDigest::new(graph_hash.strip_prefix("sha256:").ok_or(MISMATCH)?.into())
            .map_err(|_| MISMATCH)?;
    let now_ms = jiff::Timestamp::now().as_millisecond().max(0) as u64;
    if !evidence.matches_request(request, &expected, admitted_at_ms, now_ms)
        || evidence
            .proposal
            .produced_at_ms
            .saturating_sub(admitted_at_ms)
            > REQUEST_DEADLINE.as_millis() as u64
    {
        return Err(MISMATCH);
    }
    Ok(())
}

fn graph_signal_reason_code(reason: GraphSignalReason) -> &'static str {
    match reason {
        GraphSignalReason::InsufficientWarmup => "GRAPH_SIGNAL_INSUFFICIENT_WARMUP",
        GraphSignalReason::SourceUnavailable => "GRAPH_SIGNAL_SOURCE_UNAVAILABLE",
        GraphSignalReason::ResourceBusy => "GRAPH_SIGNAL_RESOURCE_BUSY",
        GraphSignalReason::InvalidInput => "GRAPH_SIGNAL_INVALID_INPUT",
        GraphSignalReason::InvalidGraph => "GRAPH_SIGNAL_INVALID_GRAPH",
        GraphSignalReason::EvaluationFailed => "GRAPH_SIGNAL_EVALUATION_FAILED",
    }
}

/// A completed request can still return `unknown` or `error` as its typed
/// Research result. Never present those as fresh, known graph observations.
fn response_for_graph_signal(id: &str, result: Result<serde_json::Value, String>) -> AgentResponse {
    let unresolved = result.as_ref().ok().is_some_and(|value| {
        match value.get("kind").and_then(serde_json::Value::as_str) {
            Some("unknown" | "error") => true,
            // Policy-supplied Hold or Flat is still a Proposal, but no Boolean
            // graph observation is known. Its quality must never be Fresh.
            Some("proposal") => {
                value
                    .get("data")
                    .and_then(|data| data.get("signal_known"))
                    .and_then(serde_json::Value::as_bool)
                    != Some(true)
            }
            _ => false,
        }
    });
    let mut response = response_for(id, result);
    if unresolved {
        response.quality = DataQuality::Degraded;
    }
    response
}

fn response_for_captured_graph_signal(
    id: &str,
    result: Result<serde_json::Value, String>,
) -> AgentResponse {
    let unresolved = result.as_ref().ok().is_some_and(|value| {
        value.get("kind").and_then(serde_json::Value::as_str) != Some("proposal")
            || value
                .pointer("/data/proposal/signal_known")
                .and_then(serde_json::Value::as_bool)
                != Some(true)
    });
    let mut response = response_for(id, result);
    if unresolved {
        response.quality = DataQuality::Degraded;
    }
    response
}

fn response_for_admission(
    id: &str,
    result: Result<serde_json::Value, CompositionAdmissionError>,
) -> AgentResponse {
    match result {
        Ok(value) => response_for(id, Ok(value)),
        Err(error) => {
            if let Some(diagnostic) = error.diagnostic() {
                let reason = format!("GRAPH_PREFLIGHT_{}", diagnostic.reason.reason_code());
                let path = diagnostic.location.to_string();
                tracing::warn!(
                    request_id = id,
                    stage = "graph_preflight",
                    reason_code = %reason,
                    field_path = %path,
                    port_index = diagnostic.port_index,
                    variant_index = diagnostic.variant_index,
                    diagnostic_reason = ?diagnostic.reason,
                    "Research composition admission rejected"
                );
                let mut response = response_for(id, Err(reason));
                if let Some(failure) = &mut response.failure {
                    failure.message = path;
                    failure.composition_diagnostic = Some(diagnostic);
                }
                response
            } else {
                response_for(id, Err(error.into()))
            }
        }
    }
}

fn response_for(id: &str, result: Result<serde_json::Value, String>) -> AgentResponse {
    let quality = match &result {
        Ok(value)
            if value
                .get("quality")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|v| matches!(v, "partial" | "missing" | "stale" | "degraded")) =>
        {
            DataQuality::Degraded
        }
        Ok(_) => DataQuality::Fresh,
        Err(_) => DataQuality::NotReady,
    };
    let (status, result, failure) = match result {
        Ok(value) => (AgentResponseStatus::Completed, Some(value), None),
        Err(code) => {
            let graph_detail = graph_preflight_detail(&code);
            let graph_field = graph_field_failure(&code);
            let source_deferred =
                okx_research_protocol::research_ipc::is_retryable_source_defer(&code);
            let retryable = source_deferred
                || code == "RESEARCH_QUEUE_FULL"
                || code == "GRAPH_SIGNAL_EDGE_TIMEOUT"
                || code == "RESEARCH_REQUEST_TIMEOUT";
            let safe_code = if source_deferred {
                "MARKET_SOURCE_RETRYABLE".into()
            } else if graph_detail.is_some() {
                "GRAPH_OPERATOR_NOT_INCREMENTAL".into()
            } else if let Some((_, reason)) = graph_field {
                format!("GRAPH_PREFLIGHT_{reason}")
            } else if code.starts_with("RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED:") {
                // Research's durable job projection publishes the same fixed
                // reason, never the byte counts or any appended raw context.
                "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED".into()
            } else if code == "GLOBAL_RANK_UNIVERSE_LIMIT:512"
                || (code.len() <= 96
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
            {
                code.clone()
            } else {
                "RESEARCH_REQUEST_FAILED".into()
            };
            let message = if let Some((step_id, operator)) = graph_detail {
                format!("graph_preflight:steps[{step_id}].op={operator}")
            } else if let Some((path, _)) = graph_field {
                path.into()
            } else {
                "Research request unavailable".into()
            };
            (
                AgentResponseStatus::Failed,
                None,
                Some(AgentFailure {
                    retryable,
                    message,
                    code: safe_code,
                    composition_diagnostic: None,
                }),
            )
        }
    };
    AgentResponse {
        schema: AGENT_RESPONSE_SCHEMA_V1.into(),
        request_id: id.into(),
        status,
        generated_at: jiff::Timestamp::now().to_string(),
        quality,
        result_schema: Some(PRODUCT_CONTRACT.into()),
        result,
        failure,
        warnings: vec![],
    }
}

fn rejected(id: &str, code: &str) -> AgentResponse {
    let mut response = response_for(id, Err(code.into()));
    response.status = AgentResponseStatus::Rejected;
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(windows)]
    const TEST_WSS_URL: &str = "wss://okx-cloudflare-mcp.okx-794.workers.dev/runtime";
    #[cfg(not(windows))]
    const TEST_WSS_URL: &str = "wss://edge.example/runtime";

    #[tokio::test]
    async fn research_starts_only_after_finite_supervisor_job_receipt() {
        use futures_util::FutureExt as _;
        use tokio::io::AsyncWriteExt as _;
        let (mut writer, mut reader) = tokio::io::duplex(256);
        writer.write_all(SUPERVISOR_GATE).await.unwrap();
        drop(writer);
        assert!(
            supervisor_gate(&mut reader, Duration::from_secs(1))
                .await
                .is_ok()
        );

        // A partial receipt must not start Research. Even the complete marker
        // is not authorization until CONTROL closes the stdin gate: a second
        // frame or a bearer appended after it must remain rejectable.
        let (mut writer, mut reader) = tokio::io::duplex(256);
        let pending = supervisor_gate(&mut reader, Duration::from_secs(1));
        tokio::pin!(pending);
        writer.write_all(&SUPERVISOR_GATE[..8]).await.unwrap();
        assert!(pending.as_mut().now_or_never().is_none());
        writer.write_all(&SUPERVISOR_GATE[8..]).await.unwrap();
        assert!(pending.as_mut().now_or_never().is_none());
        drop(writer);
        assert!(
            pending.await.is_ok(),
            "closed exact gate must release Research"
        );

        let (mut writer, mut reader) = tokio::io::duplex(256);
        writer.write_all(SUPERVISOR_GATE).await.unwrap();
        writer.write_all(b"unauthorized-extra-frame").await.unwrap();
        drop(writer);
        assert_eq!(
            supervisor_gate(&mut reader, Duration::from_secs(1))
                .await
                .unwrap_err(),
            "RESEARCH_SUPERVISOR_ASSIGNMENT_INVALID"
        );

        for invalid in [&b"READY\n"[..], &b"RESEARCH_HOST_JOB_ASSIGNED"[..]] {
            let (mut writer, mut reader) = tokio::io::duplex(256);
            writer.write_all(invalid).await.unwrap();
            drop(writer);
            assert_eq!(
                supervisor_gate(&mut reader, Duration::from_secs(1))
                    .await
                    .unwrap_err(),
                "RESEARCH_SUPERVISOR_ASSIGNMENT_INVALID"
            );
        }

        let (writer, mut reader) = tokio::io::duplex(256);
        assert_eq!(
            supervisor_gate(&mut reader, Duration::from_millis(1))
                .await
                .unwrap_err(),
            "RESEARCH_SUPERVISOR_ASSIGNMENT_TIMEOUT"
        );
        drop(writer);
    }

    fn request(
        operation: serde_json::Value,
    ) -> okx_research_protocol::edge::ResearchRequestEnvelope {
        serde_json::from_value(json!({
            "schema":"okx.agent.request/v1", "request_id":"research_request_0123456789",
            "operation":operation,
        }))
        .unwrap()
    }

    #[test]
    fn profile_has_distinct_research_hello_and_no_finance_identity() {
        let cfg = EdgeRuntimeConfig::new(
            TEST_WSS_URL.into(),
            "windows-primary".into(),
            "a".repeat(64),
            format!("ctl_{}", "b".repeat(32)),
            Zeroizing::new("d".repeat(64)),
        )
        .unwrap();
        let producer = Producer::new("c".repeat(64), None, None).unwrap();
        let hello = cfg.hello(&producer);
        let value = serde_json::to_value(&hello).unwrap();
        assert_eq!(value["type"], "hello_research");
        assert_eq!(value["runtime_profile"], "research");
        assert_eq!(value["schema"], SCHEMA);
        assert!(value.get("installation_id").is_none());
        assert!(value.get("token").is_none());
        assert!(value.get("account").is_none());
        assert!(
            EdgeRuntimeConfig::new(
                "ws://edge.example/runtime".into(),
                "windows-primary".into(),
                "a".repeat(64),
                format!("ctl_{}", "b".repeat(32)),
                Zeroizing::new("secret".into())
            )
            .is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn installed_research_bearer_is_pinned_to_control_edge_origin() {
        assert_eq!(
            EdgeRuntimeConfig::new(
                "wss://untrusted.example/runtime".into(),
                "windows-primary".into(),
                "a".repeat(64),
                format!("ctl_{}", "b".repeat(32)),
                Zeroizing::new("d".repeat(64)),
            )
            .err()
            .as_deref(),
            Some("RESEARCH_EDGE_ORIGIN_UNTRUSTED")
        );
    }

    #[test]
    fn native_owner_never_accepts_financial_or_nested_account_requests() {
        for operation in [
            json!({"type":"trade","request":{"action":"capabilities"}}),
            json!({"type":"account_summary"}),
            json!({"type":"mailbox_telemetry"}),
            json!({"type":"strategies","request":{"action":"list"}}),
        ] {
            assert!(matches!(
                ResearchCommand::try_from(request(operation)),
                Err(code) if code == "RESEARCH_OPERATION_FORBIDDEN"
            ));
        }
        assert!(matches!(
            ResearchCommand::try_from(request(json!({"type":"market_capabilities"}))),
            Ok(ResearchCommand::MarketCapabilities)
        ));
        assert!(matches!(
            ResearchCommand::try_from(request(
                json!({"type":"research","request":{"action":"capabilities"}})
            )),
            Ok(ResearchCommand::Research(_))
        ));
        let mut with_account = request(json!({"type":"market_capabilities"}));
        with_account.account = Some("okx:real:account".into());
        assert!(matches!(
            ResearchCommand::try_from(with_account),
            Err(code) if code == "RESEARCH_OPERATION_FORBIDDEN"
        ));
        let diagnostics = |account| {
            request(json!({"type":"diagnostics","request":{
                "reference":"job_123","view":"research","account":account,"cycle_id":null,"limit":null
            }}))
        };
        assert!(matches!(
            ResearchCommand::try_from(diagnostics(None::<&str>)),
            Ok(ResearchCommand::ExplainJob(Some(id))) if id == "job_123"
        ));
        assert!(matches!(
            ResearchCommand::try_from(request(json!({"type":"diagnostics","request":{
                "reference":"request:req_edge_original_01","view":"research",
                "account":null,"cycle_id":null,"limit":null
            }}))),
            Ok(ResearchCommand::ExplainJob(Some(id))) if id == "request:req_edge_original_01"
        ));
        assert!(matches!(
            ResearchCommand::try_from(diagnostics(Some("account"))),
            Err(code) if code == "RESEARCH_OPERATION_FORBIDDEN"
        ));
        let mut malformed = request(json!({"type":"market_capabilities"}));
        malformed.schema = "unsupported".into();
        assert!(matches!(
            ResearchCommand::try_from(malformed),
            Err(code) if code == "INVALID_RESEARCH_REQUEST"
        ));
    }

    #[test]
    fn graph_signal_unknown_and_error_cannot_be_fresh_edge_evidence() {
        use okx_research_protocol::research_ipc::GraphSignalDiagnostic;
        let id = "research_graph_edge_request_01";
        for outcome in [
            GraphSignalOutcome::Unknown(GraphSignalDiagnostic {
                reason: GraphSignalReason::InsufficientWarmup,
                composition_diagnostic: None,
            }),
            GraphSignalOutcome::Error(GraphSignalDiagnostic {
                reason: GraphSignalReason::InvalidGraph,
                composition_diagnostic: None,
            }),
        ] {
            let typed_wire = serde_json::to_value(outcome).unwrap();
            let response = response_for_graph_signal(id, Ok(typed_wire.clone()));
            assert_eq!(response.quality, DataQuality::Degraded);
            assert_eq!(response.status, AgentResponseStatus::Completed);
            assert_eq!(response.result, Some(typed_wire));
            assert_eq!(response.request_id, id);
        }
        assert_eq!(
            graph_signal_reason_code(GraphSignalReason::ResourceBusy),
            "GRAPH_SIGNAL_RESOURCE_BUSY"
        );
        let timed_out = response_for_graph_signal(id, Err("GRAPH_SIGNAL_EDGE_TIMEOUT".into()));
        assert_eq!(timed_out.status, AgentResponseStatus::Failed);
        assert_eq!(timed_out.quality, DataQuality::NotReady);
        assert!(timed_out.failure.unwrap().retryable);
    }

    #[test]
    fn public_graph_proposals_are_bound_to_the_exact_research_observation() {
        use okx_research_protocol::{
            research_ipc::{
                GraphClosedBar, GraphSignalInput, GraphSignalProposal, SignalDefinitionId,
                SignalDefinitionVersion, SignalInstrumentId, SignalSourceDigest,
            },
            strategy_contract::{GraphAction, GraphPosition},
        };
        let input = GraphSignalInput {
            schema: GraphSignalInput::SCHEMA.into(),
            strategy_id: SignalDefinitionId::new("causal-rising".into()).unwrap(),
            strategy_version: SignalDefinitionVersion::new("1".into()).unwrap(),
            instrument: SignalInstrumentId::new("BTC-USDT-SWAP".into()).unwrap(),
            timeframe_ms: 60_000,
            available_at_ms: 181_000,
            spec: serde_json::from_value(json!({
                "version": "okx.graph-signal/v1",
                "graph": {
                    "version": "okx.market.composition/v1",
                    "steps": [
                        {"id":"return", "op":"returns_series", "input":"close"},
                        {"id":"buy", "op":"greater_than", "input":"return", "threshold":0.0}
                    ],
                    "result_steps": ["buy"]
                },
                "signal_step":"buy", "target_if_true":1,
                "target_if_false":0, "missing":"hold"
            }))
            .unwrap(),
            bars: vec![GraphClosedBar {
                time_ms: 180_000,
                open: Some(100.0),
                high: Some(100.0),
                low: Some(100.0),
                close: Some(100.0),
                volume: Some(0.0),
            }],
        };
        let valid = GraphSignalProposal {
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
            observed_bars: 1,
            signal_known: true,
            action: GraphAction::SetTarget(GraphPosition::Long),
        };
        assert!(
            validate_graph_signal_binding(&input, &GraphSignalOutcome::Proposal(valid.clone()))
                .is_ok()
        );
        let known_wire = serde_json::to_value(GraphSignalOutcome::Proposal(valid.clone())).unwrap();
        assert_eq!(
            response_for_graph_signal("research_graph_edge_request_01", Ok(known_wire)).quality,
            DataQuality::Fresh
        );
        for action in [
            GraphAction::Hold,
            GraphAction::SetTarget(GraphPosition::Flat),
        ] {
            let mut missing = valid.clone();
            missing.signal_known = false;
            missing.action = action;
            let typed_wire = serde_json::to_value(GraphSignalOutcome::Proposal(missing)).unwrap();
            let response =
                response_for_graph_signal("research_graph_edge_request_01", Ok(typed_wire.clone()));
            assert_eq!(response.quality, DataQuality::Degraded);
            assert_eq!(response.status, AgentResponseStatus::Completed);
            assert_eq!(response.result, Some(typed_wire));
        }
        let mut wrong_candle_count = valid.clone();
        wrong_candle_count.observed_bars = 2;
        assert_eq!(
            validate_graph_signal_binding(
                &input,
                &GraphSignalOutcome::Proposal(wrong_candle_count)
            ),
            Err("GRAPH_SIGNAL_PROPOSAL_BINDING_MISMATCH")
        );
        let mut wrong_available = valid;
        wrong_available.available_at_ms += 1;
        assert_eq!(
            validate_graph_signal_binding(&input, &GraphSignalOutcome::Proposal(wrong_available)),
            Err("GRAPH_SIGNAL_PROPOSAL_BINDING_MISMATCH")
        );
        assert!(
            validate_graph_signal_binding(
                &input,
                &GraphSignalOutcome::Unknown(
                    okx_research_protocol::research_ipc::GraphSignalDiagnostic {
                        reason: GraphSignalReason::InsufficientWarmup,
                        composition_diagnostic: None,
                    }
                )
            )
            .is_ok()
        );
    }

    #[test]
    fn public_edge_frame_limit_remains_below_private_worker_ipc_limit() {
        const {
            assert!(FRAME_LIMIT < okx_research_protocol::research_ipc::MAX_FRAME_BYTES);
        }
        assert_eq!(
            parse_frame(Message::Text("x".repeat(FRAME_LIMIT + 1).into())).unwrap_err(),
            "RESEARCH_EDGE_FRAME_OVERSIZED"
        );
    }

    #[test]
    fn inbound_financial_frames_are_never_accepted() {
        let session = "session_abcdefghijklmnop";
        let rejected = OutgoingFrame::Response {
            schema: SCHEMA.into(),
            session_id: session.into(),
            connection_generation: 1,
            response: rejected(
                "research_request_0123456789",
                "RESEARCH_OPERATION_FORBIDDEN",
            ),
        };
        assert_eq!(
            parse_frame(Message::Text(
                serde_json::to_string(&rejected).unwrap().into()
            ))
            .unwrap_err(),
            "INVALID_RESEARCH_EDGE_FRAME"
        );
        let ping = IncomingFrame::Ping {
            schema: SCHEMA.into(),
            session_id: session.into(),
            connection_generation: 1,
            nonce: "ping_abcdefghijklmnop".into(),
        };
        assert!(research_session_binding(&ping, session, 1).is_ok());
        assert_eq!(
            research_session_binding(&ping, session, 2).unwrap_err(),
            "RESEARCH_EDGE_GENERATION_MISMATCH"
        );
        let frame = json!({
            "type":"risk_control", "schema":SCHEMA,
            "session_id":"session_abcdefghijklmnop", "connection_generation":1,
            "command":{"action":"stop_new_real_risk"}
        });
        // No permissive dynamic deserialization or fallback into `dispatch`.
        // An incomplete financial frame is invalid at protocol ingress.
        assert!(serde_json::from_value::<IncomingFrame>(frame).is_err());
        assert_eq!(
            response_for(
                "research_request_0123456789",
                Err("RESEARCH_OPERATION_FORBIDDEN".into())
            )
            .failure
            .as_ref()
            .unwrap()
            .code,
            "RESEARCH_OPERATION_FORBIDDEN",
        );
    }

    #[test]
    fn storage_byte_quota_response_exposes_only_typed_reason() {
        for raw in [
            "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED:used=4096,new=512,limit=4096",
            "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED:used=4096,new=512,limit=4096;SECRET_QUOTA_PAYLOAD",
        ] {
            let response = response_for("research_request_0123456789", Err(raw.into()));
            assert_eq!(response.status, AgentResponseStatus::Failed);
            let failure = response.failure.unwrap();
            assert_eq!(failure.code, "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED");
            assert_eq!(failure.message, "Research request unavailable");
            assert!(!failure.retryable);
            assert!(
                !serde_json::to_string(&failure)
                    .unwrap()
                    .contains("SECRET_QUOTA_PAYLOAD")
            );
        }

        let failure = response_for(
            "research_request_0123456789",
            Err("RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED_suffix:PRIVATE".into()),
        )
        .failure
        .unwrap();
        assert_eq!(failure.code, "RESEARCH_REQUEST_FAILED");
        assert_eq!(failure.message, "Research request unavailable");
    }

    #[test]
    fn grid_period_rejection_preserves_exact_owner_reason() {
        for code in [
            "GRAPH_GRID_OOS_MULTI_PERIOD_SELECTED_GRAPH_MISMATCH",
            "GRAPH_GRID_ANCHOR_TRANSFER_INSUFFICIENT_HOLDOUT_BARS",
            "GRAPH_GRID_ANCHOR_TRANSFER_HOLDOUT_LENGTH_MISMATCH",
        ] {
            let response = response_for("research_request_0123456789", Err(code.into()));
            assert_eq!(response.status, AgentResponseStatus::Failed);
            let failure = response.failure.unwrap();
            assert_eq!(failure.code, code);
            assert!(!failure.retryable);
        }
    }

    #[test]
    fn graph_rejection_exposes_only_bounded_typed_preflight_detail() {
        for operator in ["rolling_pearson", "rolling_stddev", "rolling_zscore"] {
            let response = response_for(
                "research_request_0123456789",
                Err(format!("GRAPH_OPERATOR_NOT_INCREMENTAL:risk_1:{operator}")),
            );
            assert_eq!(response.status, AgentResponseStatus::Failed);
            let failure = response.failure.unwrap();
            assert_eq!(failure.code, "GRAPH_OPERATOR_NOT_INCREMENTAL");
            assert_eq!(
                failure.message,
                format!("graph_preflight:steps[risk_1].op={operator}")
            );
            assert!(!failure.retryable);
        }

        for raw in [
            "composition.stream:OPERATOR_NOT_INCREMENTAL",
            "GRAPH_OPERATOR_NOT_INCREMENTAL::rolling_stddev",
            "GRAPH_OPERATOR_NOT_INCREMENTAL:risk_1:unknown_operator",
            "GRAPH_OPERATOR_NOT_INCREMENTAL:risk_1:rolling_stddev:extra",
            "GRAPH_OPERATOR_NOT_INCREMENTAL:RISK_1:rolling_stddev",
            "GRAPH_OPERATOR_NOT_INCREMENTAL:risk-1:rolling_stddev",
            "GRAPH_OPERATOR_NOT_INCREMENTAL:risk_1:rolling_stddev\nprivate",
            "GRAPH_OPERATOR_NOT_INCREMENTAL:123456789012345678901234567890123:rolling_stddev",
        ] {
            let failure = response_for("research_request_0123456789", Err(raw.into()))
                .failure
                .unwrap();
            assert_eq!(failure.code, "RESEARCH_REQUEST_FAILED", "{raw}");
            assert_eq!(failure.message, "Research request unavailable");
            assert!(!failure.retryable);
        }
    }

    #[test]
    fn graph_admission_fields_are_typed_at_edge_without_raw_error_disclosure() {
        for (raw, reason, path) in [
            (
                "graph_signal.graph.steps[1].input:INVALID_REFERENCE",
                "GRAPH_PREFLIGHT_INVALID_REFERENCE",
                "graph_signal.graph.steps[1].input",
            ),
            (
                "research.graph_backtest.costs.taker_fee_bps:OUT_OF_RANGE",
                "GRAPH_PREFLIGHT_OUT_OF_RANGE",
                "research.graph_backtest.costs.taker_fee_bps",
            ),
            (
                "composition.steps[0].input:UNIT_MISMATCH:expected=boolean:actual=price",
                "GRAPH_PREFLIGHT_UNIT_MISMATCH",
                "composition.steps[0].input",
            ),
            (
                "composition.steps[1].other:SOURCE_UNAVAILABLE",
                "GRAPH_PREFLIGHT_SOURCE_UNAVAILABLE",
                "composition.steps[1].other",
            ),
            (
                "graph_signal:SIGNAL_MUST_BE_BOOLEAN_OR_EVENT",
                "GRAPH_PREFLIGHT_SIGNAL_MUST_BE_BOOLEAN_OR_EVENT",
                "graph_signal",
            ),
            (
                "composition:CELLS_LIMIT",
                "GRAPH_PREFLIGHT_CELLS_LIMIT",
                "composition",
            ),
        ] {
            let response = rejected("research_request_0123456789", raw);
            assert_eq!(response.status, AgentResponseStatus::Rejected);
            let failure = response.failure.unwrap();
            assert_eq!(failure.code, reason, "{raw}");
            assert_eq!(failure.message, path, "{raw}");
            assert!(!failure.retryable);
        }
        for raw in [
            "graph_signal.graph.steps[1].input:INVALID_REFERENCE:private\nsecret",
            "graph_signal.graph.steps[1].input:SECRET",
            "research.graph_backtest.costs.key/value:OUT_OF_RANGE",
            "composition.stream:SOURCE_NOT_SUPPORTED:open_interest",
        ] {
            let failure = rejected("research_request_0123456789", raw)
                .failure
                .unwrap();
            assert_eq!(failure.code, "RESEARCH_REQUEST_FAILED", "{raw}");
            assert_eq!(failure.message, "Research request unavailable", "{raw}");
        }
    }

    #[tokio::test]
    async fn edge_session_rejects_trade_and_then_completes_research_on_same_socket() {
        use tokio_tungstenite::tungstenite::protocol::Role;

        let dir = tempfile::tempdir().unwrap();
        let producer = Producer::new("c".repeat(64), None, None).unwrap();
        let config = EdgeRuntimeConfig::new(
            TEST_WSS_URL.into(),
            "windows-research".into(),
            "a".repeat(64),
            format!("ctl_{}", "b".repeat(32)),
            Zeroizing::new("d".repeat(64)),
        )
        .unwrap();
        let scope = ResearchScope::new("test-research-scope".to_owned()).unwrap();
        let public = Arc::new(IndependentOkxPublicSource::new().unwrap());
        let service = AnalyticsService::new_scoped_with_producer(
            dir.path().to_path_buf(),
            PublicSourceClient::new(public.clone()),
            &scope,
            producer.clone(),
        )
        .unwrap();
        let (research_io, edge_io) = tokio::io::duplex(16 * 1024);
        let research = WebSocketStream::from_raw_socket(research_io, Role::Client, None).await;
        let mut edge = WebSocketStream::from_raw_socket(edge_io, Role::Server, None).await;
        let fake_edge = async {
            async fn receive(
                edge: &mut WebSocketStream<tokio::io::DuplexStream>,
            ) -> serde_json::Value {
                loop {
                    let frame: serde_json::Value = serde_json::from_str(
                        edge.next().await.unwrap().unwrap().to_text().unwrap(),
                    )
                    .unwrap();
                    if frame["type"] != "ping" {
                        return frame;
                    }
                }
            }

            let hello = receive(&mut edge).await;
            assert_eq!(hello["type"], "hello_research");
            assert_eq!(hello["schema"], SCHEMA);
            assert_eq!(hello["runtime_profile"], "research");
            assert_eq!(hello["host_scope"], "a".repeat(64));
            assert!(hello.get("installation_id").is_none());
            let session = "session_0123456789";
            let hello_ack = json!({
                "type":"hello_ack", "schema":SCHEMA, "session_id":session, "connection_generation":2
            });
            edge.send(Message::Text(hello_ack.to_string().into()))
                .await
                .unwrap();

            for (id, operation, governance, status) in [
                (
                    "edge_trade_request_01",
                    json!({"type":"trade","request":{"action":"capabilities"}}),
                    serde_json::Value::Null,
                    "rejected",
                ),
                (
                    "edge_governance_request",
                    json!({"type":"research","request":{"action":"capabilities"}}),
                    json!({"session_generation":2}),
                    "rejected",
                ),
                (
                    "edge_research_invalid_graph",
                    json!({"type":"research","request":{
                        "action":"event_study",
                        "idempotency_key":"edge-invalid-composition",
                        "dataset":{
                            "instrument":"BTC-USDT",
                            "timeframe_ms":60000,
                            "start_ms":0,
                            "end_ms":3600000,
                            "artifact_id":format!("sha256:{}", "a".repeat(64))
                        },
                        "data_mode":"counterfactual",
                        "study":{
                            "version":"okx.research.event-study/v1",
                            "graph":{
                                "version":"okx.market.composition/v1",
                                "steps":[{"id":"event","op":"and","input":"close","other":"volume"}],
                                "result_steps":["event"]
                            },
                            "horizon_bars":1
                        }
                    }}),
                    serde_json::Value::Null,
                    "failed",
                ),
                (
                    "edge_research_request_01",
                    json!({"type":"research","request":{"action":"capabilities"}}),
                    serde_json::Value::Null,
                    "completed",
                ),
                (
                    "edge_research_empty_catalog",
                    json!({"type":"research","request":{"action":"list","limit":10}}),
                    serde_json::Value::Null,
                    "completed",
                ),
            ] {
                let request = json!({
                    "type":"request", "schema":SCHEMA, "session_id":session, "connection_generation":2,
                    "request":{
                        "schema":"okx.agent.request/v1",
                        "request_id":id,
                        "operation":operation,
                    },
                    "operator_governance":governance,
                });
                edge.send(Message::Text(request.to_string().into()))
                    .await
                    .unwrap();
                let ack = receive(&mut edge).await;
                assert_eq!(
                    ack,
                    json!({
                        "type":"delivery_ack", "schema":SCHEMA, "session_id":session,
                        "connection_generation":2, "request_id":id,
                    })
                );
                let response = receive(&mut edge).await;
                assert_eq!(response["type"], "response");
                assert_eq!(response["schema"], SCHEMA);
                assert_eq!(response["session_id"], session);
                assert_eq!(response["connection_generation"], 2);
                assert_eq!(response["response"]["schema"], AGENT_RESPONSE_SCHEMA_V1);
                assert_eq!(response["response"]["request_id"], id);
                assert_eq!(response["response"]["status"], status);
                if status == "rejected" {
                    assert_eq!(
                        response["response"]["failure"]["code"],
                        "RESEARCH_OPERATION_FORBIDDEN"
                    );
                    assert!(response["response"]["result"].is_null());
                } else if status == "failed" {
                    assert_eq!(
                        response["response"]["failure"],
                        json!({
                            "code":"GRAPH_PREFLIGHT_UNIT_MISMATCH",
                            "message":"composition.steps[0].input",
                            "retryable":false,
                            "composition_diagnostic":{
                                "location":{"kind":"step","index":0,"field":"input"},
                                "reason":{
                                    "reason_code":"UNIT_MISMATCH",
                                    "expected_rule":"boolean",
                                    "actual_unit":"price"
                                }
                            }
                        })
                    );
                    assert!(response["response"]["result"].is_null());
                } else {
                    assert!(response["response"]["failure"].is_null());
                    assert!(response["response"]["result"].is_object());
                    if id == "edge_research_empty_catalog" {
                        assert_eq!(response["response"]["result"]["jobs"], json!([]));
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::select! {
                () = fake_edge => {},
                result = run_session(research, config.hello(&producer), &service, &public) => {
                    panic!("Research session ended unexpectedly: {result:?}");
                }
            }
        })
        .await
        .expect("Research frame round trip timed out");
    }
}

#[cfg(test)]
#[path = "edge_market_tests.rs"]
mod market_tests;

#[cfg(test)]
#[path = "edge_transport_tests.rs"]
mod transport_tests;

#[cfg(test)]
#[path = "edge_runtime/standalone_mcp_tests.rs"]
mod standalone_mcp_tests;

#[cfg(test)]
#[path = "edge_runtime/captured_graph_tests.rs"]
mod captured_graph_tests;

#[cfg(test)]
#[path = "edge_runtime/named_captured_graph_tests.rs"]
mod named_captured_graph_tests;
