//! Parsed source ingestion uses the real owner binder, USD logic and page dispatcher.
use super::*;
use crate::account_worker::{
    UnifiedFinanceWrite, UnifiedFinanceWriteReceipt,
    apply_original_unified_finance_transaction as dispatch,
};
fn captured(order: &str, trade: &str) -> CapturedFillPage {
    CapturedFillPage {
        partition: "SWAP".into(),
        cursor: SourceCursor {
            source: "fills".into(),
            stream_partition: "SWAP".into(),
            cursor: "captured-complete".into(),
            watermark: 10,
            generation: 1,
            coverage_gaps: String::new(),
        },
        rows: vec![CapturedFill {
            client_order_id: "stableclient".into(),
            bill_id: format!("bill-{trade}"),
            instrument_type: "SWAP".into(),
            sub_type: "3".into(),
            position_side: "long".into(),
            futures_source: None,
            fill: Fill {
                fill_id: format!("BTC-USDT-SWAP:{trade}:{order}"),
                instrument_id: "BTC-USDT-SWAP".into(),
                trade_id: trade.into(),
                exchange_order_id: order.into(),
                intent_id: None,
                time: 7,
                qty: Decimal::ONE,
                price: Decimal::from(100),
                fee: Decimal::new(-1, 2),
                currency: "USDT".into(),
                side: "buy".into(),
            },
        }],
    }
}
#[test]
fn risk_book_contract_unified_captured_fill_owner_and_usd_commit() {
    let fx = UsdConversionEvidence {
        observed_at: 8,
        source_digest: "fixture-fx".into(),
        usd_per_currency: std::collections::BTreeMap::from([("USDT".into(), Decimal::ONE)]),
    };
    let mut a = store_with_account("captured-A");
    let mut b = store_with_account("captured-B");
    for store in [&mut a, &mut b] {
        intent(store);
        reserve(store);
        assert!(store.begin_post("intent", 1, 4).unwrap());
    }
    a.record_outcome(
        "intent",
        IntentState::Acknowledged,
        Some("order-A"),
        "fixture-ack",
        5,
    )
    .unwrap();
    // B deliberately remains POSTING: the authenticated source can arrive
    // before its Create acknowledgement, through the original client ID.
    // Legacy production entrypoint uses the SAME binder as the unified command.
    for _ in 0..2 {
        a.ingest_captured_fills(&captured("order-A", "same-trade"), &fx)
            .unwrap();
    }
    let ap = a.path.clone();
    let bp = b.path.clone();
    drop(a);
    drop(b);
    let sa = Connection::open_with_flags(ap, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let sb = Connection::open_with_flags(bp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let file = path();
    let mut db = Connection::open(&file).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.pragma_update(None, "synchronous", "FULL").unwrap();
    db.pragma_update(None, "foreign_keys", "ON").unwrap();
    super::super::sql::unified_financial::importer::import_stopped_accounts_into_empty_finance(
        &mut db,
        "installation",
        &[&sa, &sb],
    )
    .unwrap();
    let tx = db.transaction().unwrap();
    let apply = |input, conversion| {
        dispatch(
            &tx,
            "installation",
            UnifiedFinanceWrite::IngestCapturedFills {
                account: "captured-B".into(),
                input,
                conversion,
            },
        )
    };
    for _ in 0..2 {
        assert!(matches!(
            apply(captured("order-B", "same-trade"), fx.clone()).unwrap(),
            UnifiedFinanceWriteReceipt::SourcePageIngested
        ));
    }
    let scope = Some(("installation", "captured-B"));
    let original = AccountStore::find_intent_sql(&tx, scope, "intent_id", "intent")
        .unwrap()
        .unwrap();
    assert_eq!(original.state, IntentState::Posting);
    assert!(original.exchange_order_id.is_none());
    assert_eq!(
        tx.query_row::<String, _, _>(
            "SELECT intent_id FROM fills WHERE account_key='captured-B' AND exchange_order_id='order-B'",
            [],
            |row| row.get(0),
        )
        .unwrap(),
        "intent"
    );
    let before = tx.total_changes();
    assert!(matches!(
        AccountStore::record_outcome_sql_transaction(
            &tx,
            scope,
            "intent",
            IntentState::Acknowledged,
            Some("order-A"),
            "exchange-ack",
            8,
        ),
        Err(StoreError::Invalid("ORDER_READBACK_FILL_IDENTITY_CONFLICT"))
    ));
    assert_eq!(tx.total_changes(), before, "conflicting ACK must not write");
    // The real Create rejection path has no ordId. Even a rejection with
    // the correct ordId cannot erase the independently signed execution.
    for order_id in [None, Some("order-B")] {
        assert!(matches!(
            AccountStore::record_outcome_sql_transaction(
                &tx,
                scope,
                "intent",
                IntentState::Rejected,
                order_id,
                "exchange-explicit-rejection",
                8,
            ),
            Err(StoreError::Invalid(
                "ORDER_REJECTION_CONFLICTS_WITH_SIGNED_FILL"
            ))
        ));
        assert_eq!(
            tx.total_changes(),
            before,
            "contradictory rejection must not write"
        );
    }
    assert!(
        AccountStore::operation_sql(&tx, scope, "terminal:intent")
            .unwrap()
            .is_none()
    );
    let unchanged = AccountStore::find_intent_sql(&tx, scope, "intent_id", "intent")
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.revision, original.revision);
    assert_eq!(unchanged.state, IntentState::Posting);
    assert!(unchanged.exchange_order_id.is_none());

    // Matching ACK is still accepted, despite the sibling account having
    // the same local intent/client IDs and a different venue order.
    AccountStore::record_outcome_sql_transaction(
        &tx,
        scope,
        "intent",
        IntentState::Acknowledged,
        Some("order-B"),
        "exchange-ack",
        8,
    )
    .unwrap();
    let acknowledged = AccountStore::find_intent_sql(&tx, scope, "intent_id", "intent")
        .unwrap()
        .unwrap();
    assert_eq!(acknowledged.state, IntentState::Acknowledged);
    assert_eq!(acknowledged.exchange_order_id.as_deref(), Some("order-B"));
    let sibling = AccountStore::find_intent_sql(
        &tx,
        Some(("installation", "captured-A")),
        "intent_id",
        "intent",
    )
    .unwrap()
    .unwrap();
    assert_eq!(sibling.exchange_order_id.as_deref(), Some("order-A"));
    for account in ["captured-A", "captured-B"] {
        assert_eq!(tx.query_row::<String,_,_>("SELECT intent_id FROM fills WHERE installation_id='installation' AND account_key=?1 AND trade_id='same-trade'",[account],|r|r.get(0)).unwrap(),"intent");
        assert_eq!(tx.query_row::<String,_,_>("SELECT campaign_loss FROM account_policy WHERE installation_id='installation' AND account_key=?1",[account],|r|r.get(0)).unwrap(),"0.01");
    }
    let mut oversized = captured("order-B", "oversized");
    oversized.rows = vec![oversized.rows[0].clone(); 101];
    assert!(matches!(
        apply(oversized, fx.clone()),
        Err(StoreError::Invalid("FILL_HISTORY_PAGE_TOO_LARGE"))
    ));
    let mut injected = captured("order-B", "injected");
    injected.rows[0].fill.intent_id = Some("intent".into());
    assert!(matches!(
        apply(injected, fx.clone()),
        Err(StoreError::Invalid("CAPTURE_FILL_OWNER_MUST_BE_RESOLVED"))
    ));
    assert!(matches!(
        apply(captured("order-A", "foreign"), fx.clone()),
        Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"))
    ));
    let mut wrong_id = captured("order-B", "wrong-id");
    wrong_id.rows[0].fill.fill_id = "invented".into();
    assert!(matches!(
        apply(wrong_id, fx.clone()),
        Err(StoreError::Invalid("CAPTURE_FILL_IDENTITY_INVALID"))
    ));
    let mut wrong_cursor = captured("order-B", "wrong-cursor");
    wrong_cursor.cursor.stream_partition = "SPOT".into();
    assert!(matches!(
        apply(wrong_cursor, fx.clone()),
        Err(StoreError::Invalid("SOURCE_CAPTURE_CURSOR_MISMATCH"))
    ));
    // Every requested product must agree with the authenticated response.
    // Include a foreign row before the installation boundary: even a
    // discarded row must not allow a mixed page to certify its cursor.
    for partition in ["SPOT", "MARGIN", "SWAP", "FUTURES", "OPTION"] {
        let scope = Some(("installation", "captured-B"));
        let read_cursor = || {
            AccountStore::entry_settlement_cursor_sql(&tx, scope, "fills", partition)
                .unwrap()
                .map(|c| (c.cursor, c.watermark, c.generation, c.coverage_gaps))
        };
        let before = read_cursor();
        let mut mixed = captured("order-B", "mixed-partition");
        mixed.partition = partition.into();
        mixed.cursor.stream_partition = partition.into();
        mixed.cursor.watermark = 11;
        mixed.rows[0].instrument_type = partition.into();
        let mut foreign = mixed.rows[0].clone();
        foreign.instrument_type = if partition == "SWAP" {
            "FUTURES".into()
        } else {
            "SWAP".into()
        };
        foreign.fill.time = 0;
        mixed.rows.push(foreign);
        assert!(matches!(
            apply(mixed, fx.clone()),
            Err(StoreError::Invalid("FILL_HISTORY_SOURCE_TYPE_MISMATCH"))
        ));
        assert_eq!(read_cursor(), before);
    }
    let mut wrong_instrument = captured("order-B", "wrong-instrument");
    wrong_instrument.rows[0].fill.instrument_id = "ETH-USDT-SWAP".into();
    wrong_instrument.rows[0].fill.fill_id = "ETH-USDT-SWAP:wrong-instrument:order-B".into();
    assert!(matches!(
        apply(wrong_instrument, fx.clone()),
        Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"))
    ));
    let mut unlinked = captured("order-B", "unlinked");
    unlinked.rows[0].bill_id.clear();
    apply(unlinked, fx.clone()).unwrap();
    assert_eq!(tx.query_row::<i64,_,_>("SELECT COUNT(*) FROM finance_entries WHERE source_ref='fill:BTC-USDT-SWAP:unlinked:order-B'",[],|r|r.get(0)).unwrap(),0,"SWAP without bill ID stores raw fee but cannot debit a canonical fee yet");
    let missing_fx = UsdConversionEvidence {
        usd_per_currency: Default::default(),
        ..fx
    };
    assert!(matches!(
        apply(captured("order-B", "missing-fx"), missing_fx).unwrap(),
        UnifiedFinanceWriteReceipt::SourcePageRejected {
            reason: "USD_CONVERSION_SOURCE_UNAVAILABLE"
        }
    ));
    assert_eq!(tx.query_row::<i64,_,_>("SELECT COUNT(*) FROM fills WHERE trade_id IN ('injected','foreign','wrong-id','wrong-cursor','missing-fx','mixed-partition','wrong-instrument')",[],|r|r.get(0)).unwrap(),0);
    tx.commit().unwrap();
    drop(db);
    let reopened = Connection::open(file).unwrap();
    assert_eq!(reopened.query_row::<String,_,_>("SELECT reason FROM risk_stops WHERE account_key='captured-B' AND stop_id='usd-conversion-unavailable'",[],|r|r.get(0)).unwrap(),"USD_CONVERSION_SOURCE_UNAVAILABLE");
    assert_eq!(
        reopened
            .query_row::<String, _, _>(
                "SELECT campaign_loss FROM account_policy WHERE account_key='captured-B'",
                [],
                |r| r.get(0)
            )
            .unwrap(),
        "0.01"
    );
}

#[test]
fn native_external_spot_sale_is_cash_not_a_short_and_replay_preserves_source() {
    let source = store_with_account("captured-spot");
    let source_path = source.path.clone();
    drop(source);
    let source_db =
        Connection::open_with_flags(source_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut db = Connection::open(path()).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.pragma_update(None, "synchronous", "FULL").unwrap();
    db.pragma_update(None, "foreign_keys", "ON").unwrap();
    super::super::sql::unified_financial::importer::import_stopped_accounts_into_empty_finance(
        &mut db,
        "installation",
        &[&source_db],
    )
    .unwrap();
    let tx = db.transaction().unwrap();
    let fx = UsdConversionEvidence {
        observed_at: 8,
        source_digest: "spot-fixture-fx".into(),
        usd_per_currency: std::collections::BTreeMap::from([("USDT".into(), Decimal::ONE)]),
    };
    let mut input = captured("spot-order", "spot-trade");
    input.partition = "SPOT".into();
    input.cursor.stream_partition = "SPOT".into();
    let row = &mut input.rows[0];
    row.instrument_type = "SPOT".into();
    row.position_side.clear();
    row.client_order_id.clear();
    row.fill.instrument_id = "BTC-USDT".into();
    row.fill.fill_id = "BTC-USDT:spot-trade:spot-order".into();
    row.fill.side = "sell".into();
    let apply = |input| {
        dispatch(
            &tx,
            "installation",
            UnifiedFinanceWrite::IngestCapturedFills {
                account: "captured-spot".into(),
                input,
                conversion: fx.clone(),
            },
        )
    };
    for _ in 0..2 {
        assert!(matches!(
            apply(input.clone()).unwrap(),
            UnifiedFinanceWriteReceipt::SourcePageIngested
        ));
    }
    let mut changed = input.clone();
    changed.rows[0].sub_type = "different-source".into();
    assert!(matches!(
        apply(changed),
        Err(StoreError::Invalid("IMMUTABLE_SPOT_FILL_SOURCE_CONFLICT"))
    ));
    for _ in 0..2 {
        dispatch(
            &tx,
            "installation",
            UnifiedFinanceWrite::ProjectPendingFills {
                account: "captured-spot".into(),
                limit: 100,
            },
        )
        .unwrap();
    }
    for (query, expected) in [
        ("SELECT COUNT(*) FROM position_lots", 0),
        ("SELECT COUNT(*) FROM fill_projection_pending", 0),
        ("SELECT COUNT(*) FROM fills", 1),
        (
            "SELECT COUNT(*) FROM operation_receipts WHERE kind='SPOT_FILL_SOURCE'",
            1,
        ),
        (
            "SELECT COUNT(*) FROM finance_entries WHERE component='FEE'",
            1,
        ),
    ] {
        assert_eq!(
            tx.query_row::<i64, _, _>(query, [], |r| r.get(0)).unwrap(),
            expected
        );
    }
    let mut unlinked = input;
    let row = &mut unlinked.rows[0];
    row.bill_id.clear();
    row.fill.trade_id = "unlinked-spot-trade".into();
    row.fill.fill_id = "BTC-USDT:unlinked-spot-trade:spot-order".into();
    assert!(matches!(
        apply(unlinked).unwrap(),
        UnifiedFinanceWriteReceipt::SourcePageIngested
    ));
    dispatch(
        &tx,
        "installation",
        UnifiedFinanceWrite::ProjectPendingFills {
            account: "captured-spot".into(),
            limit: 100,
        },
    )
    .unwrap();
    assert_eq!(
        tx.query_row::<i64, _, _>(
            "SELECT COUNT(*) FROM finance_entries WHERE component='FEE'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        1,
        "unlinked cash fill must not debit an independent fee before the original bill"
    );
    assert_eq!(
        tx.query_row::<i64, _, _>("SELECT COUNT(*) FROM fills", [], |r| r.get(0))
            .unwrap(),
        2
    );
    tx.commit().unwrap();
}
