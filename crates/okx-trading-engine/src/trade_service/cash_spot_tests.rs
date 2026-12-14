use super::*;

#[test]
fn cash_stop_ack_cannot_authorize_resubmit_or_replace_live_evidence() {
    let request = okx_api::CashStopOrderRequest::new(
        "BTC-USDT",
        "cashstop001",
        Decimal::ONE,
        Decimal::from(100),
    )
    .unwrap();
    let reply = okx_api::TradeResponse {
        code: "0".into(),
        message: String::new(),
        data: vec![okx_api::PlaceAlgoOrderAck {
            algo_order_id: "123".into(),
            client_order_id: "cashstop001".into(),
            status_code: "0".into(),
            status_message: String::new(),
        }],
        in_time_us: String::new(),
        out_time_us: String::new(),
    };
    verify_cash_stop_ack(&request, &reply).unwrap();
    let mut bad = reply.clone();
    bad.data[0].client_order_id = "foreign".into();
    assert!(verify_cash_stop_ack(&request, &bad).is_err());
    bad = reply.clone();
    bad.data[0].algo_order_id.clear();
    assert!(verify_cash_stop_ack(&request, &bad).is_err());
    bad = reply.clone();
    bad.data[0].status_code = "51008".into();
    assert!(verify_cash_stop_ack(&request, &bad).is_err());
    bad = reply.clone();
    bad.code = "1".into();
    assert!(verify_cash_stop_ack(&request, &bad).is_err());
    bad = reply.clone();
    bad.data.push(reply.data[0].clone());
    assert!(verify_cash_stop_ack(&request, &bad).is_err());
}

#[test]
fn cash_preview_address_is_not_a_derivative_or_same_asset() {
    assert!(cash_pair_address("BTC-USDT"));
    assert!(cash_pair_address("ETH-EUR"));
    for id in [
        "BTC-USDT-SWAP",
        "BTC-USDT-261225",
        "BTC-BTC",
        "BTC-",
        "-USDT",
    ] {
        assert!(!cash_pair_address(id));
    }
}

#[test]
fn cash_venue_body_is_derived_from_the_immutable_purchase() {
    use okx_trade_execution::risk::{CashSpotBuyInput, SpotBuyFeeCurrency};
    let input = CashSpotBuyInput {
        quote_budget: Decimal::from(101),
        available_quote: Decimal::from(100),
        limit_price: Decimal::from(100),
        tick_size: Decimal::new(1, 1),
        lot_size: Decimal::new(1, 2),
        min_base: Decimal::new(1, 2),
        max_base: Decimal::from(10),
        max_notional_usd: Decimal::from(1000),
        usd_per_quote: Decimal::ONE,
        fee_rate: Decimal::new(1, 3),
        fee_currency: SpotBuyFeeCurrency::Base,
    };
    let plan = CashSpotBuyPlan::calculate("BTC-USDT", CashSpotOrderType::Fok, &input).unwrap();
    let body = serde_json::to_value(
        cash_buy_venue_terms(&plan)
            .unwrap()
            .with_client_order_id("cashintent001")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "instId":"BTC-USDT","tdMode":"cash","side":"buy","ordType":"fok",
            "sz":"1","px":"100","tradeQuoteCcy":"USDT","pxAmendType":"0",
            "clOrdId":"cashintent001"
        })
    );
}

#[test]
fn cash_source_receipt_is_rechecked_at_completion() {
    let mut sources = CashSpotPlanSources {
        reference_generation: "reference".into(),
        fee_generation: "fee".into(),
        reference_received_at_ms: 10_000,
        quote_received_at_ms: 10_000,
        quote_exchange_at_ms: 10_000,
        funds_received_at_ms: 10_000,
        fee_received_at_ms: 10_000,
        fee_exchange_at_ms: 10_000,
        observed_at_ms: 10_000,
    };
    assert_eq!(
        SourceAges::check(&sources, 10_000)
            .unwrap()
            .quote_exchange_ms,
        0
    );
    let quote_max = crate::config::QUOTE_MAX_AGE_MS as i64;
    sources.quote_exchange_at_ms = 9_999;
    assert_eq!(
        SourceAges::check(&sources, 10_000 + quote_max).err(),
        Some("SPOT_QUOTE_EXCHANGE_STALE".into())
    );
    sources.quote_exchange_at_ms = 10_000;
    sources.fee_exchange_at_ms = 10_001;
    assert_eq!(
        SourceAges::check(&sources, 10_000).err(),
        Some("ENTRY_FEE_EXCHANGE_TIME_STALE".into())
    );
}

#[test]
fn cash_source_age_reports_the_exact_expired_source() {
    assert_eq!(source_age(900, 1000, 100, "STALE").unwrap(), 100);
    for at in [0, 899, 1001] {
        assert_eq!(
            source_age(at, 1000, 100, "SPOT_OWN_FUNDS_STALE"),
            Err("SPOT_OWN_FUNDS_STALE".into())
        );
    }
}
