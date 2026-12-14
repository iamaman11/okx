use super::*;
use crate::trade_service::{
    admission_source::{post_receipt_bound, risk_receipt_bound, verify_post_held_entry_sources},
    census::*,
    submission::{PlaceAckVerdict, completion_ack_verdict, place_ack_verdict, validate_generation},
};

#[test]
fn execute_typed_no_send_rejections_preserve_exact_public_wire() {
    let central = completed_no_send_rejection(
        None,
        RejectionOrigin::Central,
        "BUDGET_BOUND_BREACH",
        ExecuteRiskReleaseState::NotReserved,
    )
    .unwrap()
    .into_wire()
    .unwrap();
    assert_eq!(central["status"], "completed");
    assert_eq!(central["quality"], json!({"state":"not_evaluated"}));
    assert_eq!(central["warnings"], json!([]));
    assert!(central["as_of_ms"].as_i64().is_some());
    assert_eq!(
        central["data"],
        json!({
            "state":"REJECTED",
            "rejection_origin":"CENTRAL",
            "send_state":"NOT_STARTED",
            "primary_reason":"BUDGET_BOUND_BREACH",
            "risk_release_state":"NOT_RESERVED"
        })
    );
    assert!(
        !central["data"]
            .as_object()
            .unwrap()
            .contains_key("intent_id")
    );

    let local = completed_no_send_rejection(
        Some("intent_bound"),
        RejectionOrigin::Local,
        "ENTRY_SPEND_UNPROVEN",
        ExecuteRiskReleaseState::NotReserved,
    )
    .unwrap()
    .into_wire()
    .unwrap();
    assert_eq!(
        local["data"],
        json!({
            "intent_id":"intent_bound",
            "state":"REJECTED",
            "rejection_origin":"LOCAL",
            "send_state":"NOT_STARTED",
            "primary_reason":"ENTRY_SPEND_UNPROVEN",
            "risk_release_state":"NOT_RESERVED"
        })
    );
    let released = completed_no_send_rejection(
        Some("intent_bound"),
        RejectionOrigin::Local,
        "POST_FENCE_UNPROVEN",
        ExecuteRiskReleaseState::Released,
    )
    .unwrap()
    .into_wire()
    .unwrap();
    assert_eq!(released["data"]["risk_release_state"], "RELEASED");
    assert_eq!(released["data"]["send_state"], "NOT_STARTED");
}

#[test]
fn execute_typed_exchange_rejection_preserves_null_and_bound_receipt() {
    let no_central = completed_bound_exchange_rejection("intent_bound", "51000", None).unwrap();
    assert!(no_central.is_partial());
    let no_central = no_central.into_wire().unwrap();
    assert_eq!(
        no_central["data"],
        json!({
            "intent_id":"intent_bound",
            "state":"REJECTED",
            "exchange_code":"51000",
            "central_reservation":null
        })
    );
    assert!(
        no_central["data"]
            .as_object()
            .unwrap()
            .contains_key("central_reservation")
    );

    let bound = central_binding_fixture(RiskDecisionStatus::Held);
    let with_central = completed_bound_exchange_rejection("intent_bound", "51000", Some(&bound))
        .unwrap()
        .into_wire()
        .unwrap();
    assert_eq!(
        with_central["data"]["central_reservation"],
        serde_json::to_value(&bound).unwrap()
    );
}

#[test]
fn execute_typed_unproved_unsent_resolution_preserves_unknown_wire() {
    let typed = uncertain_with_unproved_unsent_resolution(
        "intent_bound",
        "POST_FENCE_OUTCOME_UNKNOWN_NO_POST",
        "SQL_COMMIT_UNCONFIRMED",
    )
    .into_wire()
    .unwrap();
    let original_clock = typed["as_of_ms"].as_i64().unwrap();
    assert_eq!(
        typed,
        json!({
            "status":"unknown",
            "intent_id":"intent_bound",
            "reason_code":"POST_FENCE_OUTCOME_UNKNOWN_NO_POST",
            "scope":"intent",
            "retryable":false,
            "next_action":"trade.status",
            "as_of_ms":original_clock,
            "unsent_resolution":{
                "state":"NOT_PROVEN",
                "reason_code":"SQL_COMMIT_UNCONFIRMED",
                "send_permission":"NOT_GRANTED"
            }
        })
    );
}

fn central_binding_fixture(status: RiskDecisionStatus) -> RiskResult {
    RiskResult {
        schema: RISK_RESULT_SCHEMA_V1.into(),
        command_id: "risk_receipt_fixture".into(),
        status,
        reason: None,
        reservation_key: Some("reservation_expected".into()),
        risk_book_sequence: Some(7),
        policy_revision: Some(3),
        existing_modelled_loss_usdt: if status == RiskDecisionStatus::PostAuthorized {
            Some("0".into())
        } else {
            None
        },
        reservation_state: if status == RiskDecisionStatus::Observed {
            Some(RiskReservationState::Held)
        } else {
            None
        },
        budget: None,
        account_budget: None,
    }
}

#[test]
fn t10_native_risk_receipt_cannot_authorize_another_reservation_or_policy() {
    let expected_key = "reservation_expected";
    let held = central_binding_fixture(RiskDecisionStatus::Held);
    assert!(risk_receipt_bound(
        &held,
        RiskDecisionStatus::Held,
        expected_key,
        3,
    ));
    let observed = central_binding_fixture(RiskDecisionStatus::Observed);
    assert!(risk_receipt_bound(
        &observed,
        RiskDecisionStatus::Observed,
        expected_key,
        3,
    ));
    for status in [RiskDecisionStatus::Held, RiskDecisionStatus::Observed] {
        let original = central_binding_fixture(status);
        assert!(original.valid());
        let mut wrong_reservation = original.clone();
        wrong_reservation.reservation_key = Some("reservation_other".into());
        assert!(wrong_reservation.valid());
        assert!(!risk_receipt_bound(
            &wrong_reservation,
            status,
            expected_key,
            3,
        ));
        let mut wrong_revision = original.clone();
        wrong_revision.policy_revision = Some(4);
        assert!(wrong_revision.valid());
        assert!(!risk_receipt_bound(
            &wrong_revision,
            status,
            expected_key,
            3,
        ));
    }
}

#[test]
fn t10_native_post_fence_requires_matching_identity_revision_and_advanced_cas() {
    let original = central_binding_fixture(RiskDecisionStatus::PostAuthorized);
    assert!(original.valid());
    assert!(post_receipt_bound(&original, "reservation_expected", 3, 6));
    assert!(!post_receipt_bound(&original, "reservation_other", 3, 6));
    assert!(!post_receipt_bound(&original, "reservation_expected", 4, 6));
    assert!(!post_receipt_bound(&original, "reservation_expected", 3, 7));
    assert!(!post_receipt_bound(&original, "reservation_expected", 3, 8));
    let mut prior_sequence = original.clone();
    prior_sequence.risk_book_sequence = Some(6);
    assert!(prior_sequence.valid());
    assert!(!post_receipt_bound(
        &prior_sequence,
        "reservation_expected",
        3,
        6,
    ));
    let mut malformed = original;
    malformed.existing_modelled_loss_usdt = None;
    assert!(!malformed.valid());
    assert!(!post_receipt_bound(
        &malformed,
        "reservation_expected",
        3,
        6,
    ));
}

fn venue_ack_fixture(
    code: &str,
    client_id: &str,
    status_code: &str,
    order_id: &str,
) -> okx_api::TradeResponse<okx_api::OrderOperationAck> {
    okx_api::TradeResponse {
        code: code.into(),
        message: String::new(),
        data: vec![okx_api::OrderOperationAck {
            order_id: order_id.into(),
            client_order_id: client_id.into(),
            request_id: String::new(),
            timestamp_ms: String::new(),
            status_code: status_code.into(),
            status_message: String::new(),
        }],
        in_time_us: String::new(),
        out_time_us: String::new(),
    }
}

#[test]
fn t10_venue_post_ack_requires_exact_order_binding_and_unambiguous_result() {
    let client = "client_order_expected";
    let accepted = venue_ack_fixture("0", client, "0", "venue_order_1");
    assert_eq!(
        place_ack_verdict(&accepted, client),
        PlaceAckVerdict::Accepted,
    );
    let denied = venue_ack_fixture("0", client, "51000", "");
    assert_eq!(
        place_ack_verdict(&denied, client),
        PlaceAckVerdict::ExplicitRejected,
    );
    assert_eq!(
        place_ack_verdict(&venue_ack_fixture("1", client, "51008", ""), client),
        PlaceAckVerdict::ExplicitRejected,
    );
    let ambiguous = [
        venue_ack_fixture("1", client, "0", "venue_order_1"),
        venue_ack_fixture("1", "different_client", "51008", ""),
        venue_ack_fixture("0", "different_client", "0", "venue_order_1"),
        venue_ack_fixture("0", client, "0", ""),
        venue_ack_fixture("0", client, "", ""),
        venue_ack_fixture("51000", client, "51000", ""),
        venue_ack_fixture("0", "different_client", "51000", ""),
    ];
    for reply in ambiguous {
        assert_eq!(place_ack_verdict(&reply, client), PlaceAckVerdict::Unknown);
    }
    let mut missing_row = accepted.clone();
    missing_row.data.clear();
    assert_eq!(
        place_ack_verdict(&missing_row, client),
        PlaceAckVerdict::Unknown,
    );
    let mut duplicate_row = accepted;
    duplicate_row.data.push(duplicate_row.data[0].clone());
    assert_eq!(
        place_ack_verdict(&duplicate_row, client),
        PlaceAckVerdict::Unknown,
    );
}

#[test]
fn cash_sale_rejection_requires_definitive_bound_no_order_ack() {
    let client = "cash-sale-client";
    for code in ["51000", "51008"] {
        let reply = venue_ack_fixture("1", client, code, "");
        assert_eq!(
            completion_ack_verdict(&reply, client, true),
            PlaceAckVerdict::ExplicitRejected
        );
    }
    for reply in [
        venue_ack_fixture("1", client, "50004", ""),
        venue_ack_fixture("1", client, "51011", ""),
        venue_ack_fixture("1", client, "51008", "existing-order"),
        venue_ack_fixture("1", "other-client", "51008", ""),
    ] {
        assert_eq!(
            completion_ack_verdict(&reply, client, true),
            PlaceAckVerdict::Unknown
        );
    }
}

#[test]
fn e1_positive_historical_usd_spot_is_classified_without_usdt_fx_guess() {
    let order: okx_api::HistoricalOrder = serde_json::from_value(serde_json::json!({
        "instType":"SPOT","instId":"BTC-USD","ordId":"123","side":"buy"
    }))
    .unwrap();
    let fill: okx_api::FillHistory = serde_json::from_value(serde_json::json!({
        "instType":"SPOT","instId":"BTC-USD","tradeId":"11","ordId":"123",
        "billId":"111","side":"buy","fillPx":"100","fillSz":"0.05",
        "fee":"-0.01","feeCcy":"USD"
    }))
    .unwrap();
    let bill: okx_api::AccountBill = serde_json::from_value(serde_json::json!({
        "billId":"111","instType":"SPOT","instId":"BTC-USD","ordId":"123",
        "tradeId":"11","ccy":"USD","fee":"-0.01","type":"2"
    }))
    .unwrap();
    let mut history = okx_api::CompleteCampaignAccountHistory {
        from_ms: 1,
        through_ms: 100,
        orders: vec![order],
        fills: vec![fill],
        bills: vec![bill],
        source_digest: "f".repeat(64),
    };
    assert_eq!(
        TradeService::historical_usd_spot_entry(&history).unwrap(),
        dec("5.01").unwrap()
    );
    history.fills[0].fee = "0.03".into();
    history.bills[0].fee = "0.03".into();
    assert_eq!(
        TradeService::historical_usd_spot_entry(&history).unwrap(),
        dec("5").unwrap(),
        "rebate neither increases nor refunds campaign entry spend"
    );
    history.fills[0].side = "sell".into();
    history.orders[0].side = "sell".into();
    history.fills[0].fee = "-0.1".into();
    history.bills[0].fee = "-0.1".into();
    assert_eq!(
        TradeService::historical_usd_spot_entry(&history).unwrap(),
        Decimal::ZERO,
        "closing notional/fee must not be charged as an opening"
    );
    history.fills[0].side = "buy".into();
    history.orders[0].side = "buy".into();
    history.fills[0].fee = "0.03".into();
    history.bills[0].fee = "0.03".into();
    history.fills[0].instrument_type = "SWAP".into();
    assert!(
        TradeService::historical_usd_spot_entry(&history).is_err(),
        "SWAP cannot be priced without historical contract unit"
    );
    history.fills[0].instrument_type = "SPOT".into();
    history.fills[0].fee_currency = "USDT".into();
    assert!(
        TradeService::historical_usd_spot_entry(&history).is_err(),
        "no observed USD/USDT rate may be promoted into a guaranteed source"
    );
    history.fills[0].fee_currency = "USD".into();
    history.bills.push(
        serde_json::from_value(serde_json::json!({
            "billId":"112","instType":"SPOT","instId":"BTC-USD",
            "ccy":"USD","fee":"-1","type":"7"
        }))
        .unwrap(),
    );
    assert!(
        TradeService::historical_usd_spot_entry(&history).is_err(),
        "standalone bills and borrow costs cannot be treated as zero"
    );
}

#[test]
fn e1_empty_history_is_zero_but_unclassified_bill_never_is() {
    let mut history = okx_api::CompleteCampaignAccountHistory {
        from_ms: 1,
        through_ms: 100,
        orders: vec![],
        fills: vec![],
        bills: vec![],
        source_digest: "f".repeat(64),
    };
    assert_eq!(
        TradeService::historical_usd_spot_entry(&history).unwrap(),
        Decimal::ZERO
    );
    history.bills.push(
        serde_json::from_value(serde_json::json!({
            "billId":"999","ccy":"USD","fee":"-1","type":"2"
        }))
        .unwrap(),
    );
    assert_eq!(
        TradeService::historical_usd_spot_entry(&history),
        Err("ENTRY_OPENING_STANDALONE_BILL_UNCLASSIFIED".into())
    );
}

#[test]
fn e1_held_entry_sources_reject_tampering_and_stale_tariffs() {
    use okx_observation::{FeeScheduleInput, FeeScheduleSnapshot};
    let stamp = "2026-10-30T00:00:00Z";
    let t = jiff::Timestamp::from_str(stamp).unwrap().as_millisecond();
    let fee = FeeScheduleSnapshot::from_input(FeeScheduleInput {
        instrument_id: "BTC-USDT-SWAP".into(),
        reference_generation: "reference-1".into(),
        source_received_at: stamp.into(),
        exchange_timestamp_ms: t.to_string(),
        level: "Lv1".into(),
        maker_rate: "-0.0002".into(),
        taker_rate: "0.0005".into(),
        exact_for_instrument: true,
    })
    .unwrap();
    let mut quote = okx_trade_execution::EntryQuoteEvidence {
        schema: "okx.entry-known-quote/v1".into(),
        account_key: "okx:real:test".into(),
        installation_id: "test".into(),
        intent_id: "intent".into(),
        plan_hash: "a".repeat(64),
        policy_revision: 1,
        instrument_id: "BTC-USDT-SWAP".into(),
        quantity: dec("1").unwrap(),
        limit_price: dec("100").unwrap(),
        contract_value: dec("1").unwrap(),
        fee_rate: dec("0.0005").unwrap(),
        maker_rate: fee.maker_rate.clone(),
        taker_rate: fee.taker_rate.clone(),
        fee_level: fee.level.clone(),
        fee_exchange_at: t,
        usd_per_usdt: Decimal::ONE,
        notional_usdt: dec("100").unwrap(),
        fee_usdt: dec("0.05").unwrap(),
        total_usdt: dec("100.05").unwrap(),
        total_usd: dec("100.05").unwrap(),
        fee_generation: fee.fee_generation.clone(),
        reference_generation: fee.reference_generation.clone(),
        fee_received_at: t,
        conversion_digest: "b".repeat(64),
        conversion_received_at: t,
        observed_at: t,
    };
    let fx = UsdConversion {
        usd_per_usdt: "1".into(),
        source_digest: "b".repeat(64),
        observed_at_ms: t as u64,
    };
    let known = entry_budget::quote(
        quote.quantity,
        quote.contract_value,
        quote.limit_price,
        quote.fee_rate,
        quote.usd_per_usdt,
    )
    .unwrap();
    // A post-HELD source check also needs fresh own collateral and
    // borrowing evidence: fee/spec/FX parity alone never grants POST.
    let mut held =
        entry_budget::EntryCostProof::source_valued_candidate(known.clone(), &fx, t + 1).unwrap();
    let source_digest = "c".repeat(64);
    held.extra_immediate_fees = entry_budget::EntryCostEvidence::NotApplicable {
        basis: "test-fee-source",
        source_digest: source_digest.clone(),
    };
    held.borrowing = entry_budget::EntryCostEvidence::NotApplicable {
        basis: "test-no-borrow",
        source_digest: source_digest.clone(),
    };
    held.collateral_or_margin = entry_budget::EntryCostEvidence::Proven {
        upper_usd: known.total_usd,
        basis: "test-margin-source",
        source_digest: source_digest.clone(),
    };
    held.available_collateral = entry_budget::EntryAvailableCollateral::Proven {
        available_lower_usd: dec("200").unwrap(),
        basis: "test-own-collateral",
        source_digest,
    };
    let mut admission = okx_trade_execution::EntryAdmissionEvidence {
        schema: "okx.entry-admission/v2".into(),
        account_key: quote.account_key.clone(),
        installation_id: quote.installation_id.clone(),
        intent_id: quote.intent_id.clone(),
        plan_hash: quote.plan_hash.clone(),
        quote_digest: "d".repeat(64),
        admission_usd_per_usdt: Decimal::ONE,
        other_entry_costs_upper_usd: Decimal::ZERO,
        entry_upper_usd: known.total_usd,
        entry_proof_digest: "e".repeat(64),
        observed_at: t,
    };
    assert!(held.verify_held_entry_admission(&quote, &admission).is_ok());
    admission.entry_upper_usd += Decimal::ONE;
    assert_eq!(
        held.verify_held_entry_admission(&quote, &admission),
        Err("POST_ENTRY_ADMISSION_COST_CHANGED".into()),
    );
    admission.entry_upper_usd = known.total_usd;
    held.available_collateral = entry_budget::EntryAvailableCollateral::Proven {
        available_lower_usd: Decimal::ONE,
        basis: "test-now-insufficient",
        source_digest: "f".repeat(64),
    };
    assert_eq!(
        held.verify_held_entry_admission(&quote, &admission),
        Err("ENTRY_COLLATERAL_INSUFFICIENT".into()),
    );
    let unproven = entry_budget::EntryCostProof::unproven_linear_quote(known.clone());
    assert_eq!(
        entry_budget::reserve_entry_evidence(&unproven, &quote, dec("101").unwrap()),
        Ok(None),
        "a correctly priced SQL quote cannot invent margin, fees, borrowing or bounded FX"
    );
    let mut tampered = unproven;
    tampered.quote.total_usd += Decimal::ONE;
    assert_eq!(
        entry_budget::reserve_entry_evidence(&tampered, &quote, dec("101").unwrap()),
        Err("ENTRY_RESERVE_QUOTE_BINDING_MISMATCH".into())
    );
    assert!(
        verify_post_held_entry_sources(&quote, &fee, "reference-1", Decimal::ONE, &fx, t + 1)
            .is_ok()
    );
    assert_eq!(
        verify_post_held_entry_sources(&quote, &fee, "reference-2", Decimal::ONE, &fx, t + 1),
        Err("ENTRY_FEE_SOURCE_SCOPE_MISMATCH".into())
    );
    assert_eq!(
        verify_post_held_entry_sources(&quote, &fee, "reference-1", dec("2").unwrap(), &fx, t + 1),
        Err("POST_ENTRY_FEE_OR_SPEC_CHANGED".into())
    );
    quote.fee_generation = "tampered".into();
    assert!(
        verify_post_held_entry_sources(&quote, &fee, "reference-1", Decimal::ONE, &fx, t + 1)
            .is_err()
    );
    quote.fee_generation = fee.fee_generation.clone();
    assert_eq!(
        verify_post_held_entry_sources(
            &quote,
            &fee,
            "reference-1",
            Decimal::ONE,
            &fx,
            t + crate::config::ACCOUNT_MAX_AGE_MS + 1
        ),
        Err("ENTRY_FEE_SOURCE_STALE".into())
    );
    // Fresh tariff and FX cannot extend the original reserved quote.
    let refreshed_at = t + crate::config::ACCOUNT_MAX_AGE_MS + 1;
    let fresh_stamp = jiff::Timestamp::from_millisecond(refreshed_at)
        .unwrap()
        .to_string();
    let refreshed_fee = FeeScheduleSnapshot::from_input(FeeScheduleInput {
        instrument_id: fee.instrument_id.clone(),
        reference_generation: fee.reference_generation.clone(),
        source_received_at: fresh_stamp,
        exchange_timestamp_ms: refreshed_at.to_string(),
        level: fee.level.clone(),
        maker_rate: fee.maker_rate.clone(),
        taker_rate: fee.taker_rate.clone(),
        exact_for_instrument: true,
    })
    .unwrap();
    let refreshed_fx = UsdConversion {
        observed_at_ms: refreshed_at as u64,
        ..fx.clone()
    };
    assert_eq!(refreshed_fee.fee_generation, quote.fee_generation);
    assert_eq!(
        verify_post_held_entry_sources(
            &quote,
            &refreshed_fee,
            "reference-1",
            Decimal::ONE,
            &refreshed_fx,
            refreshed_at
        ),
        Err("POST_ENTRY_QUOTE_EXPIRED".into())
    );
    let invalid_provenance = UsdConversion {
        source_digest: "invalid".into(),
        ..fx.clone()
    };
    assert_eq!(
        verify_post_held_entry_sources(
            &quote,
            &fee,
            "reference-1",
            Decimal::ONE,
            &invalid_provenance,
            t + 1
        ),
        Err("POST_ENTRY_FX_SOURCE_INVALID".into())
    );
    let refreshed_same_rate = UsdConversion {
        source_digest: "c".repeat(64),
        ..fx.clone()
    };
    assert!(
        verify_post_held_entry_sources(
            &quote,
            &fee,
            "reference-1",
            Decimal::ONE,
            &refreshed_same_rate,
            t + 1
        )
        .is_ok()
    );
    let modified_fx = UsdConversion {
        usd_per_usdt: "1.01".into(),
        ..fx
    };
    assert_eq!(
        verify_post_held_entry_sources(
            &quote,
            &fee,
            "reference-1",
            Decimal::ONE,
            &modified_fx,
            t + 1
        ),
        Err("POST_ENTRY_FX_CHANGED".into())
    );
}

#[test]
fn k4_post_held_fx_same_rate_or_changed_rate() {
    assert!(verify_post_held_fx("0.999000000", "0.999").is_ok());
    assert_eq!(
        verify_post_held_fx("0.999", "0.998").unwrap_err(),
        "POST_FX_SOURCE_CHANGED_REQUIRES_NEW_RESERVE"
    );
    assert_eq!(
        verify_post_held_fx("0", "1").unwrap_err(),
        "POST_FX_SOURCE_INVALID"
    );
    assert!(verify_post_held_fx("1", "invalid").is_err());
}
#[test]
fn e2_algo_census_source_age_is_part_of_cohort_proof() {
    let now_ms = 1_798_758_000_000_i64;
    assert_eq!(verified_algo_source_time(now_ms as u64, now_ms), Ok(now_ms));
    assert_eq!(
        verified_algo_source_time(0, now_ms),
        Err("COHORT_ALGO_SOURCE_STALE".into())
    );
    assert_eq!(
        verified_algo_source_time((now_ms + 1) as u64, now_ms),
        Err("COHORT_ALGO_SOURCE_STALE".into())
    );
    assert_eq!(
        verified_algo_source_time(
            (now_ms - crate::config::ACCOUNT_MAX_AGE_MS - 1) as u64,
            now_ms,
        ),
        Err("COHORT_ALGO_SOURCE_STALE".into())
    );
    assert_eq!(
        verified_algo_source_time(u64::MAX, now_ms),
        Err("COHORT_ALGO_SOURCE_TIME_INVALID".into())
    );
}

#[test]
fn e2_census_zero_external_risk_requires_exact_managed_coverage() {
    assert_eq!(
        certified_managed_external_exposure(["0", "0.000"].into_iter(), 0, 0, 0, 0, 0),
        Ok("0")
    );
    assert_eq!(
        certified_managed_external_exposure(["0", "-0.01"].into_iter(), 0, 0, 0, 0, 0),
        Err("COHORT_UNMANAGED_EXTERNAL_EXPOSURE".into())
    );
    assert_eq!(
        certified_managed_external_exposure(["0"].into_iter(), 0, 1, 0, 0, 0),
        Err("COHORT_UNMANAGED_EXTERNAL_EXPOSURE".into())
    );
    assert_eq!(
        certified_managed_external_exposure(["0"].into_iter(), 0, 0, 0, 1, 0),
        Err("COHORT_UNMANAGED_EXTERNAL_EXPOSURE".into())
    );
    assert!(certified_managed_external_exposure(["unknown"].into_iter(), 0, 0, 0, 0, 0).is_err());
    assert_eq!(
        certified_managed_external_exposure(std::iter::empty::<&str>(), 0, 0, 0, 0, 0,),
        Ok("0")
    );
}

#[test]
fn e2_census_canonical_digest_rejects_missing_duplicate_and_order_variation() {
    let keys = vec!["a".to_owned(), "b".to_owned()];
    let rows = vec![
        ("a".to_owned(), "proof_a".to_owned()),
        ("b".to_owned(), "proof_b".to_owned()),
    ];
    assert_eq!(
        canonical_census_content(rows.clone(), &keys),
        canonical_census_content(rows.iter().rev().cloned().collect(), &keys)
    );
    assert!(canonical_census_content(vec![rows[0].clone()], &keys).is_err());
    assert!(canonical_census_content(vec![rows[0].clone(), rows[0].clone()], &keys).is_err());
}

#[test]
fn e2_active_real_intents_have_complete_bounded_central_coverage() {
    let plan = IntentPlan {
        side: "buy".into(),
        position_side: "long".into(),
        quantity: dec("1").unwrap(),
        limit_price: dec("100").unwrap(),
        ..IntentPlan::default()
    };
    let mut intent = StoredIntent {
        plan,
        intent_id: "intent_123".into(),
        idempotency_key: "key_123".into(),
        request_hash: "a".repeat(64),
        client_order_id: "client_123".into(),
        state: IntentState::Prepared,
        revision: 1,
        deadline: 123,
        plan_hash: "b".repeat(64),
        policy_revision: 3,
        risk_increase: true,
        instrument_id: "BTC-USDT-SWAP".into(),
        exchange_order_id: None,
        incident: None,
    };
    let account = format!("okx:real:{}", "a".repeat(64));
    let receipt = CentralReceipt {
        reservation_key: "central:receipt_123".into(),
        account_key: account.clone(),
        installation_id: "install".into(),
        instance_id: Some("manual".into()),
        intent_id: intent.intent_id.clone(),
        plan_hash: intent.plan_hash.clone(),
        policy_revision: 3,
        receipt_hash: "c".repeat(64),
        requested_loss_usd: dec("1").unwrap(),
        conversion_digest: "d".repeat(64),
    };
    assert!(verify_local_intent_coverage(&[(intent.clone(), None)], &[], &account).is_ok());
    intent.state = IntentState::Reserved;
    assert_eq!(
        verify_local_intent_coverage(&[(intent.clone(), None)], &[], &account),
        Err("COHORT_CENTRAL_RESERVATION_MISSING".into())
    );
    assert!(
        verify_local_intent_coverage(&[(intent.clone(), Some(receipt.clone()))], &[], &account)
            .is_ok()
    );
    let mut wrong = receipt.clone();
    wrong.account_key = "other".into();
    assert_eq!(
        verify_local_intent_coverage(&[(intent.clone(), Some(wrong))], &[], &account),
        Err("COHORT_CENTRAL_RESERVATION_MISMATCH".into())
    );
    intent.state = IntentState::Posting;
    let posting =
        verify_local_intent_coverage(&[(intent.clone(), Some(receipt.clone()))], &[], &account)
            .unwrap_err();
    assert_eq!(posting, "COHORT_UNRESOLVED_POST_OUTCOME");
    assert_eq!(
        classify_managed_protection_census_error(posting),
        ManagedProtectionCensusError::PendingPeerPost,
        "SQL POSTING is an inconclusive peer event, never evidence of a lost stop"
    );
    intent.state = IntentState::Unknown;
    assert!(
        verify_local_intent_coverage(&[(intent.clone(), Some(receipt.clone()))], &[], &account)
            .is_err()
    );
    intent.state = IntentState::Acknowledged;
    assert_eq!(
        verify_local_intent_coverage(&[(intent.clone(), Some(receipt.clone()))], &[], &account),
        Err("COHORT_EXCHANGE_ORDER_ID_UNPROVEN".into())
    );
    intent.exchange_order_id = Some("venue_abc".into());
    assert!(
        verify_local_intent_coverage(&[(intent.clone(), Some(receipt.clone()))], &[], &account)
            .is_ok()
    );
    let unresolved = vec![intent.intent_id.clone()];
    assert!(
        verify_local_intent_coverage(
            &[(intent.clone(), Some(receipt.clone()))],
            &unresolved,
            &account
        )
        .is_ok()
    );
    let mut terminal = intent.clone();
    terminal.state = IntentState::Filled;
    assert_eq!(
        verify_local_intent_coverage(
            &[(terminal.clone(), Some(receipt.clone()))],
            &unresolved,
            &account
        ),
        Err("COHORT_TERMINAL_RISK_RELEASE_PENDING".into())
    );
    let confirmed_live = std::collections::BTreeSet::from([terminal.intent_id.clone()]);
    assert!(
        verify_local_intent_coverage_with_managed(
            &[(terminal.clone(), Some(receipt.clone()))],
            &unresolved,
            &account,
            None,
            &confirmed_live,
            &std::collections::BTreeSet::new(),
        )
        .is_ok(),
        "FILLED with signed live lots/protection and matched central risk is managed"
    );
    assert_eq!(
        verify_local_intent_coverage_with_managed(
            &[(terminal.clone(), None)],
            &unresolved,
            &account,
            None,
            &confirmed_live,
            &std::collections::BTreeSet::new(),
        ),
        Err("COHORT_TERMINAL_RISK_RELEASE_PENDING".into()),
        "missing central reservation must not become managed"
    );
    let mut cancelled = terminal.clone();
    cancelled.state = IntentState::Cancelled;
    assert_eq!(
        verify_local_intent_coverage_with_managed(
            &[(cancelled, Some(receipt.clone()))],
            &unresolved,
            &account,
            None,
            &confirmed_live,
            &std::collections::BTreeSet::new(),
        ),
        Err("COHORT_TERMINAL_RISK_RELEASE_PENDING".into()),
        "CANCELLED cannot acquire the FILLED live-position exception"
    );
    let mut invalid = receipt.clone();
    invalid.plan_hash = "different".into();
    assert_eq!(
        verify_local_intent_coverage_with_managed(
            &[(terminal.clone(), Some(invalid))],
            &unresolved,
            &account,
            None,
            &confirmed_live,
            &std::collections::BTreeSet::new(),
        ),
        Err("COHORT_TERMINAL_RISK_RELEASE_PENDING".into()),
        "mismatched central plan is never managed"
    );
    let scope = TerminalReleaseCensusScope {
        account_key: &account,
        intent_id: &terminal.intent_id,
        reservation_key: &receipt.reservation_key,
        plan_hash: &terminal.plan_hash,
        cash_base: None,
    };
    // The pending terminal receipt is allowed ONLY in its own release
    // census; ordinary admission/readiness still denies it.
    assert!(
        verify_local_intent_coverage_scoped(
            &[(terminal.clone(), Some(receipt.clone()))],
            &unresolved,
            &account,
            Some(scope),
        )
        .is_ok()
    );
    assert_eq!(
        verify_local_intent_coverage_scoped(
            &[(terminal.clone(), None)],
            &unresolved,
            &account,
            Some(scope),
        ),
        Err("COHORT_TERMINAL_RELEASE_RECEIPT_MISMATCH".into())
    );
    // A terminal peer is never a blanket flat-position exception: the
    // production caller may mark it only after replay-verifying its own
    // immutable account fill/bill proof and zero remaining native lots.
    let mut other = terminal.clone();
    other.intent_id = format!("{}_other", terminal.intent_id);
    let mut other_receipt = receipt.clone();
    other_receipt.intent_id = other.intent_id.clone();
    other_receipt.reservation_key = format!("{}_other", receipt.reservation_key);
    let both = vec![
        (terminal.clone(), Some(receipt.clone())),
        (other.clone(), Some(other_receipt.clone())),
    ];
    let mut pending_both = vec![terminal.intent_id.clone(), other.intent_id.clone()];
    pending_both.sort();
    assert_eq!(
        verify_local_intent_coverage_scoped(&both, &pending_both, &account, Some(scope)),
        Err("COHORT_OTHER_TERMINAL_RISK_RELEASE_PENDING".into()),
        "an unproven peer must still deny a scoped terminal RELEASE"
    );
    let empty = std::collections::BTreeSet::new();
    let validated_peer = std::collections::BTreeSet::from([other.intent_id.clone()]);
    assert!(
        verify_local_intent_coverage_with_managed(
            &both,
            &pending_both,
            &account,
            Some(scope),
            &empty,
            &validated_peer,
        )
        .is_ok(),
        "a separately source-verified peer may remain HELD while only the selected intent releases"
    );
    let mut wrong_peer = other_receipt.clone();
    wrong_peer.account_key = "different-account".into();
    assert_eq!(
        verify_local_intent_coverage_with_managed(
            &[
                (terminal.clone(), Some(receipt.clone())),
                (other.clone(), Some(wrong_peer))
            ],
            &pending_both,
            &account,
            Some(scope),
            &empty,
            &validated_peer,
        ),
        Err("COHORT_OTHER_TERMINAL_RISK_RELEASE_PENDING".into()),
        "a cross-account or mismatched peer receipt cannot receive the flat peer exception"
    );
    assert_eq!(
        verify_local_intent_coverage_with_managed(
            &both,
            &pending_both,
            &account,
            None,
            &empty,
            &validated_peer,
        ),
        Err("COHORT_TERMINAL_RISK_RELEASE_PENDING".into()),
        "normal admission/readiness must never use terminal peer evidence"
    );
    for wrong in [
        TerminalReleaseCensusScope {
            account_key: "wrong",
            ..scope
        },
        TerminalReleaseCensusScope {
            reservation_key: "wrong",
            ..scope
        },
        TerminalReleaseCensusScope {
            plan_hash: "wrong",
            ..scope
        },
    ] {
        assert_eq!(
            verify_local_intent_coverage_scoped(
                &[(terminal.clone(), Some(receipt.clone()))],
                &unresolved,
                &account,
                Some(wrong),
            ),
            Err("COHORT_TERMINAL_RELEASE_RECEIPT_MISMATCH".into())
        );
    }
    assert_eq!(
        verify_local_intent_coverage_scoped(
            &[(terminal.clone(), Some(receipt.clone()))],
            &unresolved,
            &account,
            Some(TerminalReleaseCensusScope {
                intent_id: "wrong",
                ..scope
            }),
        ),
        Err("COHORT_OTHER_TERMINAL_RISK_RELEASE_PENDING".into())
    );
    assert_eq!(
        verify_local_intent_coverage_scoped(
            &[(intent.clone(), Some(receipt.clone()))],
            &unresolved,
            &account,
            Some(scope),
        ),
        Err("COHORT_TERMINAL_RELEASE_SCOPE_UNPROVEN".into())
    );
    // Even with a correctly scoped pending release, a second unrelated
    // terminal obligation cannot be hidden in the cohort proof.
    let mut other_terminal = terminal.clone();
    other_terminal.intent_id = "intent_999".into();
    let mut other_receipt = receipt.clone();
    other_receipt.intent_id = other_terminal.intent_id.clone();
    assert_eq!(
        verify_local_intent_coverage_scoped(
            &[
                (terminal.clone(), Some(receipt.clone())),
                (other_terminal.clone(), Some(other_receipt)),
            ],
            &[terminal.intent_id.clone(), other_terminal.intent_id.clone()],
            &account,
            Some(scope),
        ),
        Err("COHORT_OTHER_TERMINAL_RISK_RELEASE_PENDING".into())
    );
    let mut attempted = intent.clone();
    attempted.state = IntentState::Prepared;
    attempted.exchange_order_id = None;
    assert_eq!(
        verify_local_intent_coverage(&[(attempted, None)], &unresolved, &account),
        Err("COHORT_UNRESOLVED_RESERVE_ATTEMPT".into())
    );
    assert_eq!(
        verify_local_intent_coverage(
            &[
                (intent.clone(), Some(receipt.clone())),
                (intent.clone(), Some(receipt.clone()))
            ],
            &[],
            &account
        ),
        Err("COHORT_LOCAL_INTENT_CORRUPT".into())
    );
    let many = vec![(intent, Some(receipt)); 100];
    assert_eq!(
        verify_local_intent_coverage(&many, &[], &account),
        Err("COHORT_LOCAL_INTENTS_TRUNCATED".into())
    );
}

#[test]
fn e2_pending_venue_order_cannot_steal_matching_client_id() {
    let plan = IntentPlan {
        side: "buy".into(),
        position_side: "long".into(),
        quantity: dec("2").unwrap(),
        limit_price: dec("100").unwrap(),
        ..IntentPlan::default()
    };
    let intent = StoredIntent {
        plan,
        intent_id: "intent_test".into(),
        idempotency_key: "test_id".into(),
        request_hash: "a".repeat(64),
        client_order_id: "client_test".into(),
        state: IntentState::Acknowledged,
        revision: 1,
        deadline: 123,
        plan_hash: "b".repeat(64),
        policy_revision: 1,
        risk_increase: true,
        instrument_id: "BTC-USDT-SWAP".into(),
        exchange_order_id: Some("exchange_test".into()),
        incident: None,
    };
    let order = okx_observation::PendingOrderState {
        order_id: "exchange_test".into(),
        client_order_id: Some("client_test".into()),
        instrument_type: "SWAP".into(),
        instrument_id: "BTC-USDT-SWAP".into(),
        side: "buy".into(),
        position_side: Some("long".into()),
        trade_mode: "cross".into(),
        order_type: "limit".into(),
        price: Some("99".into()),
        size: "2".into(),
        accumulated_fill_size: "0.5".into(),
        average_fill_price: None,
        state: "partially_filled".into(),
        reduce_only: Some(false),
        creation_time_ms: "1".into(),
        update_time_ms: "2".into(),
    };
    assert!(verify_pending_order_binding(&order, &intent).is_ok());
    let mut foreign = order.clone();
    foreign.order_id = "foreign_exchange_order".into();
    assert_eq!(
        verify_pending_order_binding(&foreign, &intent),
        Err("PENDING_ORDER_INTENT_MISMATCH".into())
    );
    let mut changed = order.clone();
    changed.side = "sell".into();
    assert!(verify_pending_order_binding(&changed, &intent).is_err());
    changed = order.clone();
    changed.size = "3".into();
    assert_eq!(
        verify_pending_order_binding(&changed, &intent),
        Err("PENDING_ORDER_QUANTITY_MISMATCH".into())
    );
    changed = order.clone();
    changed.accumulated_fill_size = "2.1".into();
    assert!(verify_pending_order_binding(&changed, &intent).is_err());
    changed = order.clone();
    changed.price = Some("101".into());
    assert_eq!(
        verify_pending_order_binding(&changed, &intent),
        Err("PENDING_ORDER_PRICE_BOUND_MISMATCH".into())
    );
    changed = order.clone();
    changed.price = None;
    assert_eq!(
        verify_pending_order_binding(&changed, &intent),
        Err("PENDING_ORDER_PRICE_UNPROVEN".into())
    );
    let mut terminal = intent;
    terminal.state = IntentState::Cancelled;
    assert!(verify_pending_order_binding(&order, &terminal).is_err());
}

#[test]
fn e2_managed_exposure_is_external_zero_only_after_exact_ownership_proof() {
    assert_eq!(
        certified_managed_external_exposure(["0", "0.5", "-1"].into_iter(), 2, 1, 1, 2, 2),
        Ok("0")
    );
    assert_eq!(
        certified_managed_external_exposure(["0"].into_iter(), 0, 0, 0, 0, 0),
        Ok("0")
    );
    for (positions, managed, orders, checked, algos, protected) in [
        (vec!["1"], 0, 0, 0, 0, 0),
        (vec!["0"], 0, 1, 0, 0, 0),
        (vec!["0"], 0, 0, 0, 1, 0),
    ] {
        assert_eq!(
            certified_managed_external_exposure(
                positions, managed, orders, checked, algos, protected
            ),
            Err("COHORT_UNMANAGED_EXTERNAL_EXPOSURE".into())
        );
    }
    assert!(certified_managed_external_exposure(["NaN"], 0, 0, 0, 0, 0).is_err());
}

#[test]
fn e2_census_uses_oldest_verified_account_and_financial_source() {
    let received = "2026-10-30T00:00:00Z";
    let t = jiff::Timestamp::from_str(received)
        .unwrap()
        .as_millisecond();
    assert_eq!(
        census_source_floor(received, "uid", "uid", true, t - 120, t + 300),
        Ok(t - 120)
    );
    assert_eq!(
        census_source_floor(received, "uid", "other", true, t, t),
        Err("COHORT_IDENTITY_MISMATCH".into())
    );
    assert_eq!(
        census_source_floor("invalid", "uid", "uid", true, t, t),
        Err("COHORT_ACCOUNT_SOURCE_TIME_INVALID".into())
    );
    assert_eq!(
        census_source_floor(received, "uid", "uid", true, t, t - 1),
        Err("COHORT_ACCOUNT_SOURCE_STALE".into())
    );
    assert_eq!(
        census_source_floor(
            received,
            "uid",
            "uid",
            true,
            t,
            t + crate::config::ACCOUNT_MAX_AGE_MS + 1,
        ),
        Err("COHORT_ACCOUNT_SOURCE_STALE".into())
    );
    assert_eq!(
        census_source_floor(received, "uid", "uid", false, t, t),
        Err("COHORT_FINANCIAL_SOURCE_INCOMPLETE".into())
    );
    assert_eq!(
        census_source_floor(
            received,
            "uid",
            "uid",
            true,
            t - crate::config::ACCOUNT_MAX_AGE_MS - 1,
            t,
        ),
        Err("COHORT_FINANCIAL_SOURCE_STALE".into())
    );
    assert_eq!(
        census_source_floor(received, "uid", "uid", true, t + 1, t),
        Err("COHORT_FINANCIAL_SOURCE_STALE".into())
    );
}

fn s2_08_legacy_request() -> TradeRequest {
    let request: TradeRequest = serde_json::from_str(
        r#"{"action":"execute","idempotency_key":"fixture_command_01","operation":"open","strategy_instance":"manual","instrument":"BTC-USDT-SWAP","side":"long","sizing":{"contracts":"1.00"},"order":{"type":"limit","limit_price":"100.00","max_entry_usd":"10.00","max_slippage_bps":0},"protection":{"stop_price":"99.00"},"expires_in_ms":30000}"#,
    )
    .unwrap();
    assert!(request.valid());
    request
}

#[test]
fn stale_generation_rejects_before_financial_or_venue_action() {
    assert_eq!(
        validate_generation(2, 1),
        Err("SOURCE_GENERATION_CHANGED".into())
    );
    assert_eq!(validate_generation(2, 2), Ok(()));
}
#[test]
fn s2_08_historical_raw_hash_requires_exact_original_request() {
    let original = s2_08_legacy_request();
    let account = format!("okx:real:{}", "a".repeat(64));
    let raw = digest(&(account.clone(), &original)).unwrap();
    let semantic = format!(
        "{:x}",
        Sha256::digest(
            original
                .canonical_semantic_json(&account)
                .unwrap()
                .as_bytes()
        )
    );
    assert_ne!(raw, semantic);
    assert!(existing_request_hash_matches(&raw, &semantic, &raw));
    assert!(existing_request_hash_matches(&semantic, &semantic, &raw));
    let mut equivalent = original.clone();
    if let TradeRequest::Execute {
        sizing: Sizing::Contracts { contracts },
        order,
        protection: Some(Protection::Price { stop_price }),
        ..
    } = &mut equivalent
    {
        *contracts = "1.0".into();
        order.limit_price = Some("100".into());
        order.max_entry_usd = Some("10".into());
        *stop_price = "99".into();
    } else {
        panic!("historical request shape");
    }
    let equivalent_raw = digest(&(account.clone(), &equivalent)).unwrap();
    let equivalent_semantic = format!(
        "{:x}",
        Sha256::digest(
            equivalent
                .canonical_semantic_json(&account)
                .unwrap()
                .as_bytes()
        )
    );
    assert_eq!(equivalent_semantic, semantic);
    assert_ne!(equivalent_raw, raw);
    assert!(
        !existing_request_hash_matches(&raw, &equivalent_semantic, &equivalent_raw),
        "an original raw receipt cannot infer decimal equivalence"
    );
}
