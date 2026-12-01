//! Independently pinned Research-only graph contract.  No trading-engine or
//! financial admission code participates in the projection or its diagnostics.
use okx_analysis::query_plan::ClosedBar;
use okx_research::graph_signal::project_graph_closed;
use okx_research_protocol::research_ipc::{
    GraphSignalDiagnostic, GraphSignalInput, GraphSignalOutcome, GraphSignalProposal,
    GraphSignalReason, HistoryCandle, PublicCandleCapture, PublicSourceHttpDelivery,
    PublicSourceReply, PublicSourceRequest, ResearchScope, SignalSourceDigest, WorkerReply,
};
use okx_research_protocol::strategy_contract::{GraphAction, GraphPosition, MissingSignalPolicy};
use okx_research_service::{
    analytics::{AnalyticsService, CapturedGraphRequest},
    source_api::{PublicSourceClient, PublicSourceProvider, SourceFuture},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

fn golden() -> (Value, GraphSignalInput) {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../contracts/graph-proposal-golden.json"
    ))
    .expect("committed golden fixture");
    assert_eq!(fixture["schema"], "okx.research.graph-proposal-golden/v1");
    let input = serde_json::from_value(fixture["input"].clone())
        .expect("exact, typed Research graph request wire");
    (fixture, input)
}

fn closed_bars(input: &GraphSignalInput) -> Vec<ClosedBar> {
    input
        .bars
        .iter()
        .map(|bar| ClosedBar {
            timestamp_ms: i64::try_from(bar.time_ms).expect("bounded admission time"),
            open: bar.open,
            high: bar.high,
            low: bar.low,
            close: bar.close,
            volume: bar.volume,
        })
        .collect()
}

#[test]
fn immutable_v1_wire_projects_a_causal_typed_target_without_engine() {
    let (golden, input) = golden();
    assert_eq!(input.spec.version, "okx.graph-signal/v1");
    assert_eq!(input.spec.graph.version, "okx.market.composition/v1");
    assert!(input.valid_at(241_000));
    // Historical replay is intentional in Research; an Engine-style TTL
    // would silently disable reproducible, offline investigations.
    assert!(input.valid_at(1_800_000_000_000));
    let projection = project_graph_closed(&input.spec, &closed_bars(&input))
        .expect("independent Research graph replay");
    assert_eq!(
        serde_json::to_value(projection.action).unwrap(),
        golden["expected"]["action"]
    );
    assert_eq!(
        projection.last_closed_ms,
        golden["expected"]["last_closed_ms"].as_i64().unwrap()
    );
    assert_eq!(
        projection.observed_bars,
        golden["expected"]["observed_bars"].as_u64().unwrap() as usize
    );
    assert_eq!(
        projection.warmup_bars,
        golden["expected"]["warmup_bars"].as_u64().unwrap() as usize
    );
    assert_eq!(
        projection.signal_known,
        golden["expected"]["signal_known"].as_bool().unwrap()
    );

    // Unknown JSON fields cannot sneak financial authority into Research.
    for name in ["account", "order", "risk", "exchange_api_key", "post"] {
        let mut smuggled = golden["input"].clone();
        smuggled[name] = json!({"unauthorized": true});
        assert!(
            serde_json::from_value::<GraphSignalInput>(smuggled).is_err(),
            "{name}"
        );
    }
}

#[test]
fn unknown_observation_is_hold_not_flat_and_policy_must_be_explicit() {
    let (_, mut input) = golden();
    input.bars.last_mut().unwrap().close = None;
    let observed = project_graph_closed(&input.spec, &closed_bars(&input)).unwrap();
    assert_eq!(observed.action, GraphAction::Hold);
    assert!(!observed.signal_known);

    input.spec.missing = MissingSignalPolicy::Flat;
    let explicit = project_graph_closed(&input.spec, &closed_bars(&input)).unwrap();
    assert_eq!(explicit.action, GraphAction::SetTarget(GraphPosition::Flat));
    assert!(!explicit.signal_known);
    assert_ne!(observed.action, explicit.action);
}

#[test]
fn source_preimage_detects_changes_to_closed_bar_bytes_and_order() {
    let (golden, input) = golden();
    let raw = input
        .source_preimage()
        .expect("bounded, canonical binary source preimage");
    assert!(!raw.is_empty());
    let initial_hash = Sha256::digest(&raw);
    assert_eq!(
        format!("{initial_hash:x}"),
        golden["expected"]["source_sha256"].as_str().unwrap()
    );

    let mut changed_high = input.clone();
    changed_high.bars[2].high = Some(107.0);
    assert_ne!(
        Sha256::digest(changed_high.source_preimage().unwrap()),
        initial_hash
    );

    let mut changed_close = input.clone();
    changed_close.bars[3].close = Some(104.000_000_000_001);
    assert_ne!(
        Sha256::digest(changed_close.source_preimage().unwrap()),
        initial_hash
    );

    let mut changed_identity = input.clone();
    changed_identity.instrument =
        okx_research_protocol::research_ipc::SignalInstrumentId::new("ETH-USDT-SWAP".into())
            .unwrap();
    assert_ne!(
        Sha256::digest(changed_identity.source_preimage().unwrap()),
        initial_hash
    );
}

fn independent_research_witness(proposal: &GraphSignalProposal, input: &GraphSignalInput) -> bool {
    let Ok(source) = input.source_preimage() else {
        return false;
    };
    proposal.matches_input(input)
        && proposal.source_sha256.as_str() == format!("{:x}", Sha256::digest(source))
        && okx_research::canonical_sha256(&input.spec)
            .is_ok_and(|sha| sha.strip_prefix("sha256:") == Some(proposal.graph_sha256.as_str()))
}

#[test]
fn typed_descriptive_proposal_is_independently_bound_to_research_evidence() {
    let (golden, input) = golden();
    let projection = project_graph_closed(&input.spec, &closed_bars(&input)).unwrap();
    let graph_hash = okx_research::canonical_sha256(&input.spec).unwrap();
    assert_eq!(
        graph_hash.strip_prefix("sha256:").unwrap(),
        golden["expected"]["graph_sha256"].as_str().unwrap(),
        "pinned GraphSignalSpec v1 canonical fingerprint"
    );
    let proposal = GraphSignalProposal {
        schema: GraphSignalProposal::SCHEMA.into(),
        strategy_id: input.strategy_id.clone(),
        strategy_version: input.strategy_version.clone(),
        instrument: input.instrument.clone(),
        timeframe_ms: input.timeframe_ms,
        graph_sha256: SignalSourceDigest::new(graph_hash[7..].to_string()).unwrap(),
        source_sha256: SignalSourceDigest::new(
            golden["expected"]["source_sha256"].as_str().unwrap().into(),
        )
        .unwrap(),
        last_closed_ms: projection.last_closed_ms as u64,
        available_at_ms: input.available_at_ms,
        produced_at_ms: input.available_at_ms,
        observed_bars: projection.observed_bars as u32,
        signal_known: projection.signal_known,
        action: projection.action,
    };
    assert!(independent_research_witness(&proposal, &input));
    assert_eq!(
        serde_json::to_value(proposal.action).unwrap(),
        golden["expected"]["action"]
    );

    let mut altered_graph = proposal.clone();
    altered_graph.graph_sha256 = SignalSourceDigest::new("a".repeat(64)).unwrap();
    assert!(!independent_research_witness(&altered_graph, &input));
    let mut altered_source = proposal.clone();
    altered_source.source_sha256 = SignalSourceDigest::new("b".repeat(64)).unwrap();
    assert!(!independent_research_witness(&altered_source, &input));
    let mut foreign_strategy = input.clone();
    foreign_strategy.strategy_version =
        okx_research_protocol::research_ipc::SignalDefinitionVersion::new("2".into()).unwrap();
    assert!(!independent_research_witness(&proposal, &foreign_strategy));

    let wire = serde_json::to_vec(&WorkerReply::GraphSignal(GraphSignalOutcome::Proposal(
        proposal.clone(),
    )))
    .unwrap();
    let decoded = serde_json::from_slice::<WorkerReply>(&wire)
        .unwrap()
        .graph_signal()
        .unwrap();
    assert_eq!(decoded, GraphSignalOutcome::Proposal(proposal));
}

#[test]
fn unknown_error_and_proposal_are_distinct_typed_research_results() {
    let unknown = GraphSignalOutcome::Unknown(GraphSignalDiagnostic {
        reason: GraphSignalReason::InsufficientWarmup,
    });
    let error = GraphSignalOutcome::Error(GraphSignalDiagnostic {
        reason: GraphSignalReason::EvaluationFailed,
    });
    assert_eq!(
        serde_json::to_value(&unknown).unwrap(),
        json!({"kind":"unknown","data":{"reason":"insufficient_warmup"}})
    );
    assert_eq!(
        serde_json::to_value(&error).unwrap(),
        json!({"kind":"error","data":{"reason":"evaluation_failed"}})
    );
    for outcome in [unknown, error] {
        let wire = serde_json::to_vec(&WorkerReply::GraphSignal(outcome.clone())).unwrap();
        assert_eq!(
            serde_json::from_slice::<WorkerReply>(&wire)
                .unwrap()
                .graph_signal()
                .unwrap(),
            outcome
        );
    }
    for rejected in [
        json!({"kind":"proposal", "data":{"action":"long"}}),
        json!({"kind":"unknown", "data":{"reason":"accepted"}}),
        json!({"kind":"unknown", "data":{"reason":"invalid_input", "order":"buy"}}),
    ] {
        assert!(serde_json::from_value::<GraphSignalOutcome>(rejected).is_err());
    }
}

#[test]
fn invalid_causality_and_malformed_wire_fail_closed_before_projection() {
    let (_, input) = golden();

    let mut future = input.clone();
    future.available_at_ms = future.bars.last().unwrap().time_ms;
    assert!(!future.valid_at(241_000));

    let mut nonmonotone = input.clone();
    nonmonotone.bars[2].time_ms = nonmonotone.bars[1].time_ms;
    assert!(!nonmonotone.valid_at(241_000));

    let mut nonfinite = input.clone();
    nonfinite.bars[0].close = Some(f64::INFINITY);
    assert!(!nonfinite.valid_at(241_000));

    let mut bad_version = serde_json::to_value(input).unwrap();
    bad_version["schema"] = json!("okx.research.graph-signal-input/v2");
    let bad: GraphSignalInput = serde_json::from_value(bad_version).unwrap();
    assert!(!bad.valid_at(241_000));

    let mut unknown_graph_field = serde_json::to_value(bad).unwrap();
    unknown_graph_field["spec"]["graph"]["future_orders"] = json!(true);
    assert!(serde_json::from_value::<GraphSignalInput>(unknown_graph_field).is_err());
}

/// A mock of the *existing* Research public GET capability, not a financial
/// adapter or a fabricated Engine signal. The Research service still has to
/// independently match these typed rows against their raw venue envelope.
struct CapturedGet {
    capture: PublicCandleCapture,
    calls: Mutex<Vec<PublicSourceRequest>>,
}

impl PublicSourceProvider for CapturedGet {
    fn request(&self, request: PublicSourceRequest) -> SourceFuture<'_> {
        self.calls.lock().unwrap().push(request);
        let capture = self.capture.clone();
        Box::pin(async move { Ok(PublicSourceReply::Candles(capture)) })
    }
}

fn captured_request() -> CapturedGraphRequest {
    let (_, input) = golden();
    CapturedGraphRequest {
        strategy_id: input.strategy_id,
        strategy_version: input.strategy_version,
        instrument: input.instrument,
        timeframe_ms: input.timeframe_ms,
        spec: input.spec,
        limit: 100,
    }
}

fn captured_rows() -> Vec<HistoryCandle> {
    let (_, input) = golden();
    input
        .bars
        .into_iter()
        .map(|bar| HistoryCandle {
            open_time_ms: bar.time_ms.to_string(),
            open: bar.open.unwrap().to_string(),
            high: bar.high.unwrap().to_string(),
            low: bar.low.unwrap().to_string(),
            close: bar.close.unwrap().to_string(),
            volume: bar.volume.unwrap().to_string(),
            volume_currency: "1".into(),
            volume_quote: None,
            confirmed: true,
        })
        .collect()
}

fn capture_with_rows(rows: Vec<HistoryCandle>, acquired_at_ms: &str) -> PublicCandleCapture {
    // Recorded OKX REST responses may arrive newest-first; the existing
    // native parser sorts by numeric UTC-open timestamp before matching rows.
    let data: Vec<Vec<String>> = rows
        .iter()
        .rev()
        .map(|row| {
            vec![
                row.open_time_ms.clone(),
                row.open.clone(),
                row.high.clone(),
                row.low.clone(),
                row.close.clone(),
                row.volume.clone(),
                row.volume_currency.clone(),
                if row.confirmed { "1" } else { "0" }.into(),
            ]
        })
        .collect();
    let raw_body = serde_json::to_vec(&json!({"code":"0", "msg":"", "data":data})).unwrap();
    let body_bytes = raw_body.len() as u64;
    PublicCandleCapture {
        raw_body,
        rows,
        acquired_at_ms: acquired_at_ms.into(),
        http_delivery: Some(PublicSourceHttpDelivery {
            transport_send_invocations: 1,
            response_status: 200,
            response_body_bytes: body_bytes,
        }),
    }
}

async fn evaluate_captured(
    request: CapturedGraphRequest,
    capture: PublicCandleCapture,
) -> (GraphSignalOutcome, Vec<PublicSourceRequest>) {
    let root = tempfile::tempdir().unwrap();
    let source = Arc::new(CapturedGet {
        capture,
        calls: Mutex::new(Vec::new()),
    });
    let scope = ResearchScope::new("captured-graph-contract".into()).unwrap();
    let service = AnalyticsService::new_scoped(
        root.path().to_path_buf(),
        PublicSourceClient::new(source.clone()),
        &scope,
    )
    .unwrap();
    let outcome = service
        .evaluate_captured_graph_signal(request)
        .await
        .unwrap();
    let calls = source.calls.lock().unwrap().clone();
    (outcome, calls)
}

#[tokio::test]
async fn captured_public_get_produces_the_same_typed_graph_without_trading_authority() {
    let (golden, _) = golden();
    let request = captured_request();
    let observed_at_ms = 300_001_u64;
    let (result, calls) = evaluate_captured(
        request.clone(),
        capture_with_rows(captured_rows(), &observed_at_ms.to_string()),
    )
    .await;
    assert!(matches!(
        calls.as_slice(),
        [PublicSourceRequest::Candles { instrument, bar, limit, after: None, before: None, queued: true }]
            if instrument == "BTC-USDT-SWAP" && bar == "1m" && *limit == 100
    ));
    let GraphSignalOutcome::Proposal(proposal) = result else {
        panic!("expected a typed proposal from an independently checked public GET");
    };
    assert_eq!(proposal.available_at_ms, observed_at_ms);
    assert!(proposal.produced_at_ms >= proposal.available_at_ms);
    assert_eq!(proposal.last_closed_ms, 240_000);
    assert_eq!(proposal.observed_bars, 4);
    assert_eq!(proposal.action, GraphAction::SetTarget(GraphPosition::Long));
    assert!(proposal.signal_known);
    assert_eq!(
        proposal.graph_sha256.as_str(),
        golden["expected"]["graph_sha256"].as_str().unwrap()
    );
    assert_eq!(
        proposal.source_sha256.as_str(),
        golden["expected"]["source_sha256"].as_str().unwrap()
    );
    let wire = serde_json::to_value(proposal).unwrap();
    for forbidden in ["account", "order", "risk", "execution", "send_enabled"] {
        assert!(wire.get(forbidden).is_none(), "{forbidden}");
    }

    // Identical immutable source bytes, captured in a later Research GET,
    // must keep its source/graph identities and action. Observation time is
    // separate evidence; it never claims first venue publication time.
    let (later, _) = evaluate_captured(request, capture_with_rows(captured_rows(), "360001")).await;
    let GraphSignalOutcome::Proposal(later) = later else {
        panic!("expected later captured proposal");
    };
    assert_eq!(
        later.source_sha256.as_str(),
        golden["expected"]["source_sha256"].as_str().unwrap()
    );
    assert_eq!(
        later.graph_sha256.as_str(),
        golden["expected"]["graph_sha256"].as_str().unwrap()
    );
    assert_eq!(later.action, GraphAction::SetTarget(GraphPosition::Long));
    assert_eq!(later.available_at_ms, 360_001);

    // OKX can include the *currently forming* newest candle in every public
    // GET. That observation is never part of a closed-bar graph, its decision
    // or its fingerprint; only the four confirmed prefix bars contribute.
    let mut with_forming = captured_rows();
    with_forming.push(HistoryCandle {
        open_time_ms: "300000".into(),
        open: "104".into(),
        high: "108".into(),
        low: "103".into(),
        close: "107".into(),
        volume: "10".into(),
        volume_currency: "1".into(),
        volume_quote: None,
        confirmed: false,
    });
    let (observed, _) = evaluate_captured(
        captured_request(),
        capture_with_rows(with_forming, "300001"),
    )
    .await;
    let GraphSignalOutcome::Proposal(observed) = observed else {
        panic!("the forming tail must be excluded, not treated as a closed bar");
    };
    assert_eq!(observed.last_closed_ms, 240_000);
    assert_eq!(observed.observed_bars, 4);
    assert_eq!(observed.action, GraphAction::SetTarget(GraphPosition::Long));
    assert_eq!(
        observed.source_sha256.as_str(),
        golden["expected"]["source_sha256"].as_str().unwrap(),
        "unfinished candle must not enter the closed-prefix SHA"
    );
}

#[tokio::test]
async fn captured_graph_source_failures_never_produce_a_target() {
    let good = capture_with_rows(captured_rows(), "300001");
    let mut invalid = Vec::new();

    let mut unconfirmed_inside = captured_rows();
    unconfirmed_inside[1].confirmed = false;
    invalid.push((
        "interior-unconfirmed",
        capture_with_rows(unconfirmed_inside, "300001"),
    ));
    let mut only_unconfirmed = captured_rows()[..1].to_vec();
    only_unconfirmed[0].confirmed = false;
    invalid.push((
        "only-unconfirmed",
        capture_with_rows(only_unconfirmed, "120001"),
    ));
    invalid.push(("not-closed", capture_with_rows(captured_rows(), "299999")));
    invalid.push(("bad-clock", capture_with_rows(captured_rows(), "NaN")));
    invalid.push(("zero-clock", capture_with_rows(captured_rows(), "0")));

    let mut duplicate = captured_rows();
    duplicate[2].open_time_ms = duplicate[1].open_time_ms.clone();
    invalid.push(("duplicate", capture_with_rows(duplicate, "300001")));

    let mut tampered_rows = good.clone();
    tampered_rows.rows.last_mut().unwrap().close = "101".into();
    invalid.push(("raw-mismatch", tampered_rows));

    let mut missing_receipt = good.clone();
    missing_receipt.http_delivery = None;
    invalid.push(("no-receipt", missing_receipt));
    let mut bad_status = good.clone();
    bad_status.http_delivery.as_mut().unwrap().response_status = 500;
    invalid.push(("http-failure", bad_status));
    let mut bad_length = good.clone();
    bad_length
        .http_delivery
        .as_mut()
        .unwrap()
        .response_body_bytes += 1;
    invalid.push(("body-length", bad_length));
    let mut double_send = good.clone();
    double_send
        .http_delivery
        .as_mut()
        .unwrap()
        .transport_send_invocations = 2;
    invalid.push(("double-send", double_send));

    for (name, captured) in invalid {
        let (outcome, calls) = evaluate_captured(captured_request(), captured).await;
        assert_eq!(calls.len(), 1, "{name}");
        assert!(
            !matches!(outcome, GraphSignalOutcome::Proposal(_)),
            "{name}: invalid Research capture became a decision"
        );
    }

    // Input admission rejects malformed requests without even asking a host
    // to send a GET. No fallback to caller-supplied candle timestamps exists.
    for limit in [0, 101] {
        let mut request = captured_request();
        request.limit = limit;
        let (result, calls) = evaluate_captured(request, good.clone()).await;
        assert!(matches!(result, GraphSignalOutcome::Error(_)));
        assert!(calls.is_empty());
    }
}

#[tokio::test]
async fn captured_graph_warmup_is_unknown_not_a_financial_hold_or_flat() {
    let (outcome, _) = evaluate_captured(
        captured_request(),
        capture_with_rows(captured_rows()[..1].to_vec(), "120001"),
    )
    .await;
    assert_eq!(
        outcome,
        GraphSignalOutcome::Unknown(GraphSignalDiagnostic {
            reason: GraphSignalReason::InsufficientWarmup,
        })
    );
}
