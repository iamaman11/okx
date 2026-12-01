//! Independently pinned Research-only graph contract.  No trading-engine or
//! financial admission code participates in the projection or its diagnostics.
use okx_analysis::query_plan::ClosedBar;
use okx_research::graph_signal::project_graph_closed;
use okx_research_protocol::research_ipc::{
    GraphSignalDiagnostic, GraphSignalInput, GraphSignalOutcome, GraphSignalProposal,
    GraphSignalReason, SignalSourceDigest, WorkerReply,
};
use okx_research_protocol::strategy_contract::{GraphAction, GraphPosition, MissingSignalPolicy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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
