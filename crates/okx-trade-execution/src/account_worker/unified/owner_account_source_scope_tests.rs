//! Actual captured-source ingestion on a fresh one-file Native owner.
//! Parsed authenticated-producer DTOs are explicit component inputs, not HTTP
//! authentication evidence or permission to trade. No financial/source INSERTs.
use super::UnifiedFinanceHandle;
use crate::{
    AccountMeta, CapturedBill, CapturedBillPage, CapturedFill, CapturedFillPage, Fill,
    NewFinanceInstallation, OpeningSnapshot, SourceCursor, StoreError, UsdConversionEvidence,
};
use rust_decimal::Decimal;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const INSTALLATION: &str = "installation_identical_venue_sources";
const INSTRUMENT: &str = "BTC-USDT-SWAP";
const FILL_ID: &str = "BTC-USDT-SWAP:same-trade:same-order";
fn key(label: char) -> String {
    format!("okx:real:{}", label.to_string().repeat(64))
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(3)
}
fn source_write_deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}
fn cursor(source: &str, partition: &str) -> SourceCursor {
    SourceCursor {
        source: source.into(),
        stream_partition: partition.into(),
        cursor: "same-source-cursor".into(),
        watermark: 200,
        generation: 1,
        coverage_gaps: String::new(),
    }
}
fn conversion() -> UsdConversionEvidence {
    UsdConversionEvidence {
        observed_at: 200,
        source_digest: "f".repeat(64),
        usd_per_currency: BTreeMap::from([("USDT".into(), Decimal::ONE)]),
    }
}
fn fills(fee: Decimal) -> CapturedFillPage {
    CapturedFillPage {
        partition: "SWAP".into(),
        cursor: cursor("fills", "SWAP"),
        rows: vec![CapturedFill {
            fill: Fill {
                fill_id: FILL_ID.into(),
                instrument_id: INSTRUMENT.into(),
                trade_id: "same-trade".into(),
                exchange_order_id: "same-order".into(),
                intent_id: None,
                time: 150,
                qty: Decimal::ONE,
                price: Decimal::from(100),
                fee,
                currency: "USDT".into(),
                side: "buy".into(),
            },
            client_order_id: "same-client".into(),
            bill_id: "same-bill".into(),
            instrument_type: "SWAP".into(),
            sub_type: "3".into(),
            position_side: "long".into(),
            futures_source: None,
        }],
    }
}
fn bills(fee: Decimal) -> CapturedBillPage {
    CapturedBillPage {
        cursor: cursor("bills", "account"),
        rows: vec![CapturedBill {
            bill_id: "same-bill".into(),
            client_order_id: "same-client".into(),
            order_id: "same-order".into(),
            instrument_id: INSTRUMENT.into(),
            trade_id: "same-trade".into(),
            bill_type: "2".into(),
            bill_sub_type: "3".into(),
            currency: "USDT".into(),
            time: 151,
            fee: Some(fee),
            pnl: Some(Decimal::ZERO),
            balance_change: Some(fee),
            futures_source: None,
        }],
    }
}
async fn initialize(owner: &UnifiedFinanceHandle, label: char) {
    let opening = OpeningSnapshot {
        opening_equity_usd: Decimal::from(100),
        source_ref: label.to_string().repeat(64),
        observed_at: 100,
        positions: 0,
        orders: 0,
        conditional_orders: 0,
        liabilities: Decimal::ZERO,
        balances: vec![("USDT".into(), Decimal::from(100))],
    };
    owner
        .initialize_account(
            deadline(),
            AccountMeta {
                account_key: key(label),
                installation_id: INSTALLATION.into(),
                initialized_at: 100,
                opening_source: opening.source_ref.clone(),
                initialize_operation_id: format!("connect_source_scope_{label}"),
                release_id: "a".repeat(40),
            },
            opening,
            label.to_string().repeat(64),
        )
        .await
        .unwrap();
}
type Facts = Vec<(String, String, String, i64, i64, i64)>;
async fn facts(owner: &UnifiedFinanceHandle) -> Facts {
    owner.submit(|db| {
        let mut query = db.prepare("SELECT p.account_key,p.campaign_loss,t.amount,
            (SELECT COUNT(*) FROM fills f WHERE f.installation_id=p.installation_id AND f.account_key=p.account_key),
            (SELECT COUNT(*) FROM bills b WHERE b.installation_id=p.installation_id AND b.account_key=p.account_key),
            (SELECT COUNT(*) FROM finance_entries e WHERE e.installation_id=p.installation_id AND e.account_key=p.account_key AND e.component='FEE')
            FROM account_policy p JOIN finance_totals t ON t.installation_id=p.installation_id AND t.account_key=p.account_key AND t.currency='USDT' AND t.component='FEE' ORDER BY p.account_key")?;
        Ok(query.query_map([], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?.collect::<Result<Vec<_>,_>>()?)
    }).await.unwrap()
}
async fn close(owner: UnifiedFinanceHandle) {
    let mut stopped = owner.termination_signal();
    drop(owner);
    if !*stopped.borrow() {
        tokio::time::timeout(Duration::from_secs(3), stopped.changed())
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn risk_book_contract_fresh_owner_identical_venue_ids_are_account_scoped_and_deduplicated() {
    let root = std::env::temp_dir().join(format!(
        "okx-identical-venue-source-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_source_scope_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    initialize(&owner, 'b').await;
    owner
        .submit(|db| {
            for label in ['a', 'b'] {
                let account = key(label);
                let scope = Some((INSTALLATION, account.as_str()));
                let origin = crate::AccountStore::source_capture_initialized_at_sql(db, scope)?;
                let state = crate::AccountStore::source_capture_state_sql(db, scope)?;
                assert_eq!(origin, state.initialized_at);
                assert_eq!(origin, 100);
            }
            assert!(matches!(
                crate::AccountStore::source_capture_initialized_at_sql(
                    db,
                    Some((INSTALLATION, &key('f'))),
                ),
                Err(StoreError::Invalid("UNIFIED_SOURCE_ACCOUNT_NOT_FOUND"))
            ));
            Ok(())
        })
        .await
        .unwrap();
    // Expiry at the typed page boundary must leave original facts and
    // coverage unchanged, allowing the same source to be captured again.
    let before = owner
        .source_capture_state(key('a'), deadline())
        .await
        .unwrap();
    let money_before = facts(&owner).await;
    let expired = Instant::now();
    let expiry_before = owner.sql_timing().expired_before_enqueue;
    assert!(matches!(
        owner
            .ingest_captured_fills(expired, key('a'), fills(Decimal::new(-1, 1)), conversion())
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert!(matches!(
        owner
            .ingest_captured_bills(expired, key('a'), bills(Decimal::new(-1, 1)), conversion())
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert!(matches!(
        owner
            .ingest_captured_history(
                expired,
                key('a'),
                vec![(fills(Decimal::new(-1, 1)), conversion())],
                Some((bills(Decimal::new(-1, 1)), conversion())),
            )
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert!(matches!(
        owner.project_pending_fills(expired, key('a'), 100).await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert!(matches!(
        owner
            .attribute_pending_funding(expired, key('a'), conversion(), 100)
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    let nav = crate::AccountNavSnapshot {
        as_of: 200,
        generation: 1,
        source_version: "1:expired-source".into(),
        source_ref: "expired-source".into(),
        equity_usd: Decimal::from(100),
        balances: vec![("USDT".into(), Decimal::from(100))],
        complete: true,
    };
    assert!(matches!(
        owner
            .project_account_nav(expired, key('a'), nav.clone())
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert!(matches!(
        owner
            .project_complete_capture_nav(expired, key('a'), nav, conversion())
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert!(matches!(
        owner
            .source_cursor(
                expired,
                key('a'),
                "strategy_valuation".into(),
                "account".into()
            )
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    let after = owner
        .source_capture_state(key('a'), deadline())
        .await
        .unwrap();
    assert_eq!(before.initialized_at, after.initialized_at);
    assert_eq!(
        serde_json::to_value(&before.cursors.spot).unwrap(),
        serde_json::to_value(&after.cursors.spot).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&before.cursors.swap).unwrap(),
        serde_json::to_value(&after.cursors.swap).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&before.cursors.bills).unwrap(),
        serde_json::to_value(&after.cursors.bills).unwrap()
    );
    assert_eq!(facts(&owner).await, money_before);
    let counts = owner
        .submit(|db| {
            Ok((
                db.query_row("SELECT COUNT(*) FROM fills", [], |r| r.get::<_, i64>(0))?,
                db.query_row("SELECT COUNT(*) FROM bills", [], |r| r.get::<_, i64>(0))?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(counts, (0, 0));
    assert_eq!(owner.sql_timing().expired_before_enqueue, expiry_before + 8);
    // Exactly the same order/trade/fill/bill IDs, but deliberately different
    // amounts. A global identity or accidental cross-account JOIN cannot pass.
    for (label, fee) in [('a', Decimal::new(-1, 1)), ('b', Decimal::new(-2, 1))] {
        let mut pages = vec![(fills(fee), conversion())];
        for partition in ["SPOT", "MARGIN", "FUTURES", "OPTION"] {
            pages.push((
                CapturedFillPage {
                    partition: partition.into(),
                    cursor: cursor("fills", partition),
                    rows: Vec::new(),
                },
                conversion(),
            ));
        }
        let jobs_before = owner.sql_timing().observed_jobs;
        owner
            .ingest_captured_history(
                source_write_deadline(),
                key(label),
                pages,
                Some((bills(fee), conversion())),
            )
            .await
            .unwrap();
        assert_eq!(owner.sql_timing().observed_jobs, jobs_before + 1);
        let state = owner
            .source_capture_state(key(label), deadline())
            .await
            .unwrap();
        for cursor in [
            state.cursors.spot,
            state.cursors.margin,
            state.cursors.swap,
            state.cursors.futures,
            state.cursors.options,
            state.cursors.bills,
        ] {
            assert_eq!(cursor.unwrap().watermark, 200);
        }
    }
    let expected = vec![
        (key('a'), "0.1".into(), "-0.1".into(), 1, 1, 1),
        (key('b'), "0.2".into(), "-0.2".into(), 1, 1, 1),
    ];
    assert_eq!(facts(&owner).await, expected);
    let jobs_before = owner.sql_timing().observed_jobs;
    let duplicate = fills(Decimal::new(-1, 1));
    assert!(matches!(
        owner
            .ingest_captured_history(
                source_write_deadline(),
                key('a'),
                vec![(duplicate.clone(), conversion()), (duplicate, conversion())],
                None,
            )
            .await,
        Err(StoreError::Invalid("SOURCE_CAPTURE_BATCH_INVALID"))
    ));
    assert_eq!(owner.sql_timing().observed_jobs, jobs_before);
    assert_eq!(facts(&owner).await, expected);
    // A conflicting SWAP page must not advance its own cursor, while an
    // independent, verified empty MARGIN page still commits in the same turn.
    let mut conflicting = fills(Decimal::new(-2, 1));
    conflicting.cursor.watermark = 201;
    let margin = CapturedFillPage {
        partition: "MARGIN".into(),
        cursor: SourceCursor {
            watermark: 201,
            ..cursor("fills", "MARGIN")
        },
        rows: Vec::new(),
    };
    assert!(matches!(
        owner
            .ingest_captured_history(
                source_write_deadline(),
                key('a'),
                vec![(conflicting, conversion()), (margin, conversion())],
                None,
            )
            .await,
        Err(StoreError::Invalid("IMMUTABLE_FILL_CONFLICT"))
    ));
    let state = owner
        .source_capture_state(key('a'), deadline())
        .await
        .unwrap();
    assert_eq!(state.cursors.swap.unwrap().watermark, 200);
    assert_eq!(state.cursors.margin.unwrap().watermark, 201);
    for (account, watermark) in [('a', 201), ('b', 200)] {
        let before = owner.sql_timing().observed_jobs;
        let sources = owner
            .entry_settlement_sources(deadline(), key(account), "missing".into(), "MARGIN".into())
            .await
            .unwrap();
        assert_eq!(owner.sql_timing().observed_jobs, before + 1);
        assert!(sources.receipt.is_none());
        assert_eq!(sources.fill_cursor.unwrap().watermark, watermark);
        assert_eq!(sources.bill_cursor.unwrap().watermark, 200);
    }
    assert_eq!(facts(&owner).await, expected);
    for (label, fee) in [('b', Decimal::new(-2, 1)), ('a', Decimal::new(-1, 1))] {
        owner
            .ingest_captured_bills(
                source_write_deadline(),
                key(label),
                bills(fee),
                conversion(),
            )
            .await
            .unwrap();
        owner
            .ingest_captured_fills(
                source_write_deadline(),
                key(label),
                fills(fee),
                conversion(),
            )
            .await
            .unwrap();
    }
    assert_eq!(
        facts(&owner).await,
        expected,
        "fill+bill source replay is one fee, not two fees per account"
    );
    // Reusing B's observed amount under A is a conflicting A replay, not a
    // lookup of B's source. The transaction must leave both accounts intact.
    assert!(matches!(
        owner
            .ingest_captured_fills(
                source_write_deadline(),
                key('a'),
                fills(Decimal::new(-2, 1)),
                conversion()
            )
            .await,
        Err(StoreError::Invalid("IMMUTABLE_FILL_CONFLICT"))
    ));
    assert!(matches!(
        owner
            .ingest_captured_bills(
                source_write_deadline(),
                key('a'),
                bills(Decimal::new(-2, 1)),
                conversion()
            )
            .await,
        Err(StoreError::Invalid(_))
    ));
    assert!(
        owner
            .ingest_captured_fills(
                source_write_deadline(),
                key('f'),
                fills(Decimal::new(-1, 1)),
                conversion()
            )
            .await
            .is_err()
    );
    assert_eq!(facts(&owner).await, expected);
    // The local capture projection uses a single original SQL owner job.
    // An invalid NAV may not undo its already accepted local prefix or
    // manufacture complete coverage. Use A's exact history, never B's.
    let nav = crate::AccountNavSnapshot {
        as_of: 200,
        generation: 1,
        source_version: "1:combined-capture".into(),
        source_ref: "combined-capture".into(),
        equity_usd: Decimal::from(100),
        balances: vec![("USDT".into(), Decimal::from(100))],
        complete: true,
    };
    let pending_counts = |db: &mut rusqlite::Connection| {
        let count = |label| {
            db.query_row(
                "SELECT COUNT(*) FROM fill_projection_pending WHERE installation_id=?1 AND account_key=?2",
                rusqlite::params![INSTALLATION, key(label)],
                |r| r.get::<_, i64>(0),
            )
        };
        Ok((count('a')?, count('b')?))
    };
    assert_eq!(owner.submit(pending_counts).await.unwrap(), (1, 1));
    let before_nav = owner
        .source_cursor(
            deadline(),
            key('a'),
            "account_snapshot".into(),
            "account".into(),
        )
        .await
        .unwrap();
    let mut invalid_nav = nav.clone();
    invalid_nav.generation = 2;
    assert!(matches!(
        owner
            .project_complete_capture_nav(
                source_write_deadline(),
                key('a'),
                invalid_nav,
                conversion(),
            )
            .await,
        Err(StoreError::Invalid("ACCOUNT_NAV_SOURCE_HISTORY_INCOMPLETE"))
    ));
    assert_eq!(owner.submit(pending_counts).await.unwrap(), (0, 1));
    let after_refusal = owner
        .source_cursor(
            deadline(),
            key('a'),
            "account_snapshot".into(),
            "account".into(),
        )
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&after_refusal).unwrap(),
        serde_json::to_value(&before_nav).unwrap()
    );
    let jobs_before = owner.sql_timing().observed_jobs;
    owner
        .project_complete_capture_nav(source_write_deadline(), key('a'), nav.clone(), conversion())
        .await
        .unwrap();
    assert_eq!(owner.sql_timing().observed_jobs, jobs_before + 1);
    let cursor = owner
        .source_cursor(
            deadline(),
            key('a'),
            "account_snapshot".into(),
            "account".into(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cursor.watermark, 200);
    assert_eq!(cursor.generation, 1);
    assert!(cursor.coverage_gaps.is_empty());
    assert!(before_nav.is_none_or(|old| old.watermark < cursor.watermark));
    owner
        .project_complete_capture_nav(source_write_deadline(), key('a'), nav.clone(), conversion())
        .await
        .unwrap();
    let mut conflicting_nav = nav;
    conflicting_nav.equity_usd = Decimal::from(101);
    assert!(matches!(
        owner
            .project_complete_capture_nav(
                source_write_deadline(),
                key('a'),
                conflicting_nav,
                conversion(),
            )
            .await,
        Err(StoreError::Invalid("IMMUTABLE_NAV_SOURCE_CONFLICT"))
    ));
    assert_eq!(facts(&owner).await, expected);
    // These observations are intentionally unowned; ingestion cannot create a
    // trade intent, reservation, receipt or a live campaign grant.
    let authority_rows = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM intents", [], |r| r.get(0))?,
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM risk_receipts", [], |r| r.get(0))?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(authority_rows, (0, 0));
    close(owner).await;
    let reopened = UnifiedFinanceHandle::open_native(root, INSTALLATION.into())
        .await
        .unwrap();
    assert_eq!(facts(&reopened).await, expected);
    reopened
        .ingest_captured_bills(
            source_write_deadline(),
            key('a'),
            bills(Decimal::new(-1, 1)),
            conversion(),
        )
        .await
        .unwrap();
    reopened
        .ingest_captured_fills(
            source_write_deadline(),
            key('b'),
            fills(Decimal::new(-2, 1)),
            conversion(),
        )
        .await
        .unwrap();
    assert_eq!(facts(&reopened).await, expected);
    verify_empty_history_nav(&reopened).await;
    assert_eq!(facts(&reopened).await, expected);
    close(reopened).await;
}

async fn verify_empty_history_nav(owner: &UnifiedFinanceHandle) {
    use crate::account_worker::CapturedHistoryBatch;
    let batch = |through| {
        let point = |source, partition| SourceCursor {
            cursor: String::new(),
            watermark: through,
            ..cursor(source, partition)
        };
        CapturedHistoryBatch {
            fills: ["SPOT", "MARGIN", "SWAP", "FUTURES", "OPTION"]
                .into_iter()
                .map(|partition| {
                    (
                        CapturedFillPage {
                            partition: partition.into(),
                            cursor: point("fills", partition),
                            rows: vec![],
                        },
                        conversion(),
                    )
                })
                .collect(),
            bills: Some((
                CapturedBillPage {
                    cursor: point("bills", "account"),
                    rows: vec![],
                },
                conversion(),
            )),
        }
    };
    let mut nav = crate::AccountNavSnapshot {
        as_of: 300,
        generation: 1,
        source_version: "1:empty".into(),
        source_ref: "empty".into(),
        equity_usd: Decimal::from(100),
        balances: vec![("USDT".into(), Decimal::from(100))],
        complete: true,
    };
    let before = owner.sql_timing();
    let mut economic = batch(300);
    economic.fills[2].0.rows = fills(Decimal::new(-1, 1)).rows;
    let mut pending = batch(300);
    pending.bills.as_mut().unwrap().0.cursor.cursor = "pending".into();
    let mut stale = batch(300);
    stale.fills[0].0.cursor.generation = 2;
    for invalid in [economic, pending, stale, batch(299)] {
        assert!(matches!(
            owner
                .project_empty_capture_nav(
                    source_write_deadline(),
                    key('a'),
                    invalid,
                    nav.clone(),
                    conversion()
                )
                .await,
            Err(StoreError::Invalid("SOURCE_CAPTURE_BATCH_INVALID"))
        ));
    }
    assert_eq!(owner.sql_timing().observed_jobs, before.observed_jobs);
    owner
        .project_empty_capture_nav(
            source_write_deadline(),
            key('a'),
            batch(300),
            nav.clone(),
            conversion(),
        )
        .await
        .unwrap();
    let after = owner.sql_timing();
    assert_eq!(after.observed_jobs, before.observed_jobs + 1);
    assert_eq!(after.writes.commits, before.writes.commits + 1);
    nav.as_of = 301;
    nav.source_ref.clear();
    assert!(matches!(
        owner
            .project_empty_capture_nav(
                source_write_deadline(),
                key('a'),
                batch(301),
                nav,
                conversion()
            )
            .await,
        Err(StoreError::Invalid("ACCOUNT_NAV_SOURCE_INVALID"))
    ));
    let state = owner
        .source_capture_state(key('a'), deadline())
        .await
        .unwrap();
    assert_eq!(state.cursors.completed_through_ms(), Some(301));
    let mark = owner
        .source_cursor(
            deadline(),
            key('a'),
            "account_snapshot".into(),
            "account".into(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        mark.watermark, 300,
        "a rejected NAV cannot advance its own cursor"
    );
}

// Source receipt and economic history must be committed as one unit. The
// signed producer DTO is explicit, never a proof of position ownership.
#[tokio::test]
async fn native_futures_bill_sources_commit_with_history_and_refuse_conflicts() {
    let root = std::env::temp_dir().join(format!(
        "okx-futures-bill-source-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_source_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    initialize(&owner, 'b').await;
    let page = |pnl: Decimal| {
        let mut page = bills(Decimal::ZERO);
        let row = &mut page.rows[0];
        row.instrument_id = "BTC-USDT-261225".into();
        row.bill_id = "same-settlement".into();
        row.order_id.clear();
        row.client_order_id.clear();
        row.trade_id.clear();
        row.bill_type = "34".into();
        row.bill_sub_type = "355".into();
        row.pnl = Some(pnl);
        row.balance_change = Some(pnl);
        row.futures_source = Some(crate::FuturesBillSource {
            instrument_type: "FUTURES".into(),
            margin_mode: "cross".into(),
            reported_size: "0.10".into(),
            reported_price: String::new(),
            reported_pnl: pnl.to_string(),
            reported_fee: "0".into(),
            reported_balance_change: pnl.to_string(),
            reported_position_balance_change: String::new(),
            reported_position_balance: String::new(),
            reported_balance: String::new(),
        });
        page
    };
    for (label, amount) in [('a', Decimal::ONE), ('b', Decimal::from(2))] {
        for _ in 0..2 {
            owner
                .ingest_captured_bills(
                    source_write_deadline(),
                    key(label),
                    page(amount),
                    conversion(),
                )
                .await
                .unwrap();
        }
    }
    let mut conflicting = page(Decimal::ONE);
    conflicting.cursor.watermark = 201;
    conflicting.rows[0]
        .futures_source
        .as_mut()
        .unwrap()
        .reported_price = "1000".into();
    assert!(matches!(
        owner
            .ingest_captured_bills(source_write_deadline(), key('a'), conflicting, conversion())
            .await,
        Err(StoreError::Invalid(
            "IMMUTABLE_FUTURES_BILL_SOURCE_CONFLICT"
        ))
    ));
    let mut missing = page(Decimal::ONE);
    missing.rows[0].bill_id = "missing-source".into();
    missing.rows[0].futures_source = None;
    missing.cursor.watermark = 202;
    assert!(matches!(
        owner
            .ingest_captured_bills(source_write_deadline(), key('a'), missing, conversion())
            .await,
        Err(StoreError::Invalid("FUTURES_BILL_SOURCE_UNAVAILABLE"))
    ));
    let mut mismatched = page(Decimal::ONE);
    mismatched.rows[0].bill_id = "mismatched-source".into();
    mismatched.rows[0]
        .futures_source
        .as_mut()
        .unwrap()
        .reported_pnl = "2".into();
    mismatched.cursor.watermark = 203;
    assert!(matches!(
        owner
            .ingest_captured_bills(source_write_deadline(), key('a'), mismatched, conversion())
            .await,
        Err(StoreError::Invalid("FUTURES_BILL_SOURCE_AMOUNT_CONFLICT"))
    ));
    // The bill exists, but without an independently captured public price
    // it cannot become a lifecycle calculation.
    assert!(matches!(
        owner
            .futures_lifecycle_candidate(
                key('a'),
                crate::FuturesSourceRegion::Global,
                "same-settlement".into(),
                crate::finance::FuturesPositionSide::Long,
                150,
                deadline(),
            )
            .await,
        Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_NOT_FOUND"))
    ));
    close(owner).await;
    let reopened = UnifiedFinanceHandle::open_native(root, INSTALLATION.into())
        .await
        .unwrap();
    let rows = reopened.submit(|db| {
        let mut query = db.prepare("SELECT s.account_key,s.reported_pnl,s.reported_size,
            s.reported_price,b.amount FROM futures_bill_sources s JOIN bills b USING(installation_id,account_key,bill_id)
            ORDER BY s.account_key")?;
        Ok(query.query_map([], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,
            r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?)))?
            .collect::<Result<Vec<_>,_>>()?)
    }).await.unwrap();
    assert_eq!(
        rows,
        vec![
            (
                key('a'),
                "1".into(),
                "0.10".into(),
                String::new(),
                "1".into()
            ),
            (
                key('b'),
                "2".into(),
                "0.10".into(),
                String::new(),
                "2".into()
            )
        ]
    );
    let counts = reopened
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM bills", [], |r| r.get(0))?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM finance_entries WHERE component='REALIZED_PNL'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM source_cursors WHERE source='bills' AND watermark=200",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM position_lots", [], |r| r.get(0))?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(counts, (2, 2, 2, 0));
    close(reopened).await;
}

#[tokio::test]
async fn native_public_futures_price_receipt_is_exact_immutable_and_not_money_authority() {
    use crate::{FuturesEventPriceKind, FuturesEventPriceSource, FuturesSourceRegion};

    let root = std::env::temp_dir().join(format!(
        "okx-futures-event-price-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_price_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    initialize(&owner, 'b').await;
    let make = |price: &str, kind: FuturesEventPriceKind, demo: bool, another: bool| {
        let detail = match kind {
            FuturesEventPriceKind::DailySettlement => serde_json::json!({
                "instId":"BTC-USDT-261225","settlePx":price
            }),
            FuturesEventPriceKind::Delivery => serde_json::json!({
                "insId":"BTC-USDT-261225","px":price,"type":"delivery"
            }),
        };
        let mut data = vec![serde_json::json!({"ts":"200","details":[detail]})];
        if another {
            data.push(serde_json::json!({"ts":"199","details":[]}));
        }
        let raw_response =
            serde_json::to_vec(&serde_json::json!({"code":"0","data":data})).unwrap();
        FuturesEventPriceSource {
            kind,
            region: FuturesSourceRegion::Global,
            demo,
            instrument_id: "BTC-USDT-261225".into(),
            event_at_ms: 200,
            price: Decimal::from_str_exact(price).unwrap(),
            http_status: 200,
            transport_send_invocations: 1,
            response_body_bytes: raw_response.len() as u64,
            raw_response,
        }
    };
    let daily = FuturesEventPriceKind::DailySettlement;
    let source = make("100.01", daily, false, false);
    let first = owner
        .record_futures_event_price(source_write_deadline(), key('a'), source.clone())
        .await
        .unwrap();
    assert!(!first.replayed);
    let replay = owner
        .record_futures_event_price(
            source_write_deadline(),
            key('b'),
            make("100.010", daily, false, true),
        )
        .await
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.price, first.price);
    assert_eq!(replay.raw_sha256, first.raw_sha256);
    assert!(matches!(
        owner
            .record_futures_event_price(
                source_write_deadline(),
                key('a'),
                make("100.02", daily, false, false)
            )
            .await,
        Err(StoreError::Invalid(
            "IMMUTABLE_FUTURES_EVENT_PRICE_CONFLICT"
        ))
    ));
    let mut false_price = source.clone();
    false_price.price = Decimal::ONE;
    assert!(matches!(
        owner
            .record_futures_event_price(source_write_deadline(), key('a'), false_price)
            .await,
        Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_CONFLICT"))
    ));
    let mut wrong_time = source.clone();
    wrong_time.event_at_ms = 201;
    assert!(
        owner
            .record_futures_event_price(source_write_deadline(), key('a'), wrong_time)
            .await
            .is_err()
    );
    let mut wrong_delivery = source.clone();
    wrong_delivery.transport_send_invocations = 2;
    assert!(
        owner
            .record_futures_event_price(source_write_deadline(), key('a'), wrong_delivery)
            .await
            .is_err()
    );
    assert!(
        owner
            .record_futures_event_price(source_write_deadline(), key('f'), source.clone())
            .await
            .is_err()
    );
    // Separate public facts: neither environment nor event kind is silently
    // collapsed into the original settlement event.
    for other in [
        make("101", daily, true, false),
        make("102", FuturesEventPriceKind::Delivery, false, false),
    ] {
        assert!(
            !owner
                .record_futures_event_price(source_write_deadline(), key('a'), other)
                .await
                .unwrap()
                .replayed
        );
    }
    close(owner).await;
    let reopened = UnifiedFinanceHandle::open_native(root, INSTALLATION.into())
        .await
        .unwrap();
    let replay = reopened
        .record_futures_event_price(source_write_deadline(), key('a'), source)
        .await
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.raw_sha256, first.raw_sha256);
    let read = reopened
        .futures_event_price(
            key('b'),
            FuturesSourceRegion::Global,
            "BTC-USDT-261225".into(),
            daily,
            200,
            deadline(),
        )
        .await
        .unwrap();
    // A real account reads the real price even when a distinct demo price
    // and delivery price exist at exactly the same event time.
    assert_eq!(read.price, first.price);
    assert_eq!(read.raw_sha256, first.raw_sha256);
    for (account, region, at) in [
        (key('a'), FuturesSourceRegion::Eea, 200),
        (key('a'), FuturesSourceRegion::Global, 199),
        (key('f'), FuturesSourceRegion::Global, 200),
    ] {
        assert!(
            reopened
                .futures_event_price(
                    account,
                    region,
                    "BTC-USDT-261225".into(),
                    daily,
                    at,
                    deadline(),
                )
                .await
                .is_err()
        );
    }
    let counts = reopened
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM futures_event_prices", [], |r| {
                    r.get(0)
                })?,
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM bills", [], |r| r.get(0))?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM finance_entries WHERE component='REALIZED_PNL'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM position_lots", [], |r| r.get(0))?,
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM risk_receipts", [], |r| r.get(0))?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(counts, (3, 0, 0, 0, 0));
    close(reopened).await;
}

#[tokio::test]
async fn native_futures_fill_source_preserves_unknown_and_exact_replay() {
    use crate::FuturesFillSource;

    let root = std::env::temp_dir().join(format!(
        "okx-futures-fill-source-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_fill_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    initialize(&owner, 'b').await;
    let page = |pnl: &str| {
        let mut page = fills(Decimal::ZERO);
        page.partition = "FUTURES".into();
        page.cursor.stream_partition = "FUTURES".into();
        let row = &mut page.rows[0];
        row.instrument_type = "FUTURES".into();
        row.fill.instrument_id = "BTC-USDT-261225".into();
        row.fill.fill_id = "BTC-USDT-261225:same-trade:same-order".into();
        row.position_side = "long".into();
        row.futures_source = Some(FuturesFillSource {
            reported_fill_pnl: pnl.into(),
            reported_fill_time_ms: "150".into(),
            reported_timestamp_ms: "151".into(),
        });
        page
    };
    for (label, pnl) in [('a', ""), ('b', "-1.2500")] {
        for _ in 0..2 {
            owner
                .ingest_captured_fills(source_write_deadline(), key(label), page(pnl), conversion())
                .await
                .unwrap();
        }
    }
    let mut conflicting = page("0");
    conflicting.cursor.watermark = 201;
    assert!(matches!(
        owner
            .ingest_captured_fills(source_write_deadline(), key('a'), conflicting, conversion())
            .await,
        Err(StoreError::Invalid(
            "IMMUTABLE_FUTURES_FILL_SOURCE_CONFLICT"
        ))
    ));
    let mut absent = page("");
    absent.rows[0].futures_source = None;
    absent.cursor.watermark = 202;
    assert!(matches!(
        owner
            .ingest_captured_fills(source_write_deadline(), key('a'), absent, conversion())
            .await,
        Err(StoreError::Invalid("FUTURES_FILL_SOURCE_UNAVAILABLE"))
    ));
    let mut wrong_time = page("");
    wrong_time.rows[0]
        .futures_source
        .as_mut()
        .unwrap()
        .reported_fill_time_ms = "149".into();
    wrong_time.cursor.watermark = 203;
    assert!(matches!(
        owner
            .ingest_captured_fills(source_write_deadline(), key('a'), wrong_time, conversion())
            .await,
        Err(StoreError::Invalid("FUTURES_FILL_SOURCE_IDENTITY_INVALID"))
    ));
    close(owner).await;
    let reopened = UnifiedFinanceHandle::open_native(root, INSTALLATION.into())
        .await
        .unwrap();
    let rows = reopened
        .submit(|db| {
            let mut statement = db.prepare(
                "SELECT account_key,reported_fill_pnl,reported_fill_time_ms,reported_timestamp_ms,
                    bill_id,position_side FROM futures_fill_sources ORDER BY account_key",
            )?;
            Ok(statement
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap();
    for (row, (label, pnl)) in rows.iter().zip([('a', ""), ('b', "-1.2500")]) {
        assert_eq!(
            row,
            &(
                key(label),
                pnl.into(),
                "150".into(),
                "151".into(),
                "same-bill".into(),
                "long".into()
            )
        );
    }
    assert_eq!(rows.len(), 2);
    let counts = reopened.submit(|db| {
        Ok((
            db.query_row::<i64, _, _>("SELECT COUNT(*) FROM fills", [], |r| r.get(0))?,
            db.query_row::<i64, _, _>("SELECT COUNT(*) FROM source_cursors WHERE source='fills' AND stream_partition='FUTURES' AND watermark=200", [], |r| r.get(0))?,
            db.query_row::<i64, _, _>("SELECT COUNT(*) FROM finance_entries WHERE component='REALIZED_PNL'", [], |r| r.get(0))?,
            db.query_row::<i64, _, _>("SELECT COUNT(*) FROM position_lots", [], |r| r.get(0))?,
        ))
    }).await.unwrap();
    assert_eq!(counts, (2, 2, 0, 0));
    close(reopened).await;
}

// Trade bill evidence is independent of the fill producer and preserves
// the settlement currency and explicit zero-vs-missing reported PnL.
#[tokio::test]
async fn native_futures_trade_bill_retains_original_close_source() {
    let root = std::env::temp_dir().join(format!(
        "okx-futures-trade-bill-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_trade_bill_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    let mut page = bills(Decimal::ZERO);
    let row = &mut page.rows[0];
    row.instrument_id = "BTC-USDT-261225".into();
    row.bill_sub_type = "5".into();
    row.pnl = Some(Decimal::new(125, 2));
    row.balance_change = row.pnl;
    row.futures_source = Some(crate::FuturesBillSource {
        instrument_type: "FUTURES".into(),
        margin_mode: "cross".into(),
        reported_size: "1".into(),
        reported_price: "130".into(),
        reported_pnl: "1.2500".into(),
        reported_fee: "0".into(),
        reported_balance_change: "1.25".into(),
        reported_position_balance_change: String::new(),
        reported_position_balance: String::new(),
        reported_balance: String::new(),
    });
    for _ in 0..2 {
        owner
            .ingest_captured_bills(
                source_write_deadline(),
                key('a'),
                page.clone(),
                conversion(),
            )
            .await
            .unwrap();
    }
    let mut missing = page.clone();
    missing.rows[0].bill_id = "missing-ordinary-source".into();
    missing.rows[0].futures_source = None;
    missing.cursor.watermark = 201;
    assert!(matches!(
        owner
            .ingest_captured_bills(source_write_deadline(), key('a'), missing, conversion())
            .await,
        Err(StoreError::Invalid("FUTURES_BILL_SOURCE_UNAVAILABLE"))
    ));
    let mut conflict = page;
    conflict.cursor.watermark = 201;
    conflict.rows[0]
        .futures_source
        .as_mut()
        .unwrap()
        .reported_price = "131".into();
    assert!(matches!(
        owner
            .ingest_captured_bills(source_write_deadline(), key('a'), conflict, conversion())
            .await,
        Err(StoreError::Invalid(
            "IMMUTABLE_FUTURES_BILL_SOURCE_CONFLICT"
        ))
    ));
    let facts = owner
        .submit(|db| {
            let row: (String,String,String,String,String,String) = db.query_row(
            "SELECT b.kind,b.currency,s.reported_pnl,s.reported_price,o.exchange_order_id,o.trade_id
             FROM futures_bill_sources s JOIN bills b USING(installation_id,account_key,bill_id)
             JOIN bill_order_sources o USING(installation_id,account_key,bill_id)",
            [],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))
        )?;
            let amount: String = db.query_row(
            "SELECT amount FROM finance_totals WHERE component='REALIZED_PNL' AND currency='USDT'",
            [], |r| r.get(0)
        )?;
            let watermark: i64 = db.query_row(
                "SELECT watermark FROM source_cursors WHERE source='bills'",
                [],
                |r| r.get(0),
            )?;
            Ok((row, amount, watermark))
        })
        .await
        .unwrap();
    assert_eq!(
        facts,
        (
            (
                "2:5".into(),
                "USDT".into(),
                "1.2500".into(),
                "130".into(),
                "same-order".into(),
                "same-trade".into()
            ),
            "1.25".into(),
            200
        )
    );
    close(owner).await;
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn native_futures_unlinked_fill_fee_waits_for_original_bill() {
    let root = std::env::temp_dir().join(format!(
        "okx-futures-unlinked-fee-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_fee_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    let fee = Decimal::new(-1, 1);
    let mut page = fills(fee);
    page.partition = "FUTURES".into();
    page.cursor.stream_partition = "FUTURES".into();
    let row = &mut page.rows[0];
    row.instrument_type = "FUTURES".into();
    row.fill.instrument_id = "BTC-USDT-261225".into();
    row.fill.fill_id = "BTC-USDT-261225:same-trade:same-order".into();
    row.bill_id.clear();
    row.futures_source = Some(crate::FuturesFillSource {
        reported_fill_pnl: "0".into(),
        reported_fill_time_ms: "150".into(),
        reported_timestamp_ms: "151".into(),
    });
    owner
        .ingest_captured_fills(source_write_deadline(), key('a'), page, conversion())
        .await
        .unwrap();
    let before = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM futures_fill_sources", [], |r| {
                    r.get(0)
                })?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM finance_entries WHERE component='FEE'",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(before, (1, 0));
    let mut page = bills(fee);
    let row = &mut page.rows[0];
    row.instrument_id = "BTC-USDT-261225".into();
    row.futures_source = Some(crate::FuturesBillSource {
        instrument_type: "FUTURES".into(),
        margin_mode: "cross".into(),
        reported_size: "1".into(),
        reported_price: "100".into(),
        reported_pnl: "0".into(),
        reported_fee: "-0.1".into(),
        reported_balance_change: "-0.1".into(),
        reported_position_balance_change: String::new(),
        reported_position_balance: String::new(),
        reported_balance: String::new(),
    });
    for _ in 0..2 {
        owner
            .ingest_captured_bills(
                source_write_deadline(),
                key('a'),
                page.clone(),
                conversion(),
            )
            .await
            .unwrap();
    }
    // The historical facts are durable, but the generic pending projector
    // must not synthesize a second fee or lot before lifecycle reconciliation.
    assert!(matches!(
        owner
            .project_pending_fills(source_write_deadline(), key('a'), 100)
            .await,
        Err(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED"))
    ));
    let after = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM finance_entries WHERE component='FEE'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT amount FROM finance_totals WHERE component='FEE' AND currency='USDT'",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(after, (1, "-0.1".into()));
    let projection = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM fill_projection_pending",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM position_lots", [], |r| r.get(0))?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM finance_entries WHERE component='REALIZED_PNL'",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(projection, (1, 0, 0));

    // The older FUTURES fill remains unacknowledged, but a bounded regular
    // projection must commit the later independent SWAP fill.
    let mut regular = fills(Decimal::ZERO);
    let row = &mut regular.rows[0];
    row.fill.fill_id = format!("{INSTRUMENT}:regular-trade:regular-order");
    row.fill.trade_id = "regular-trade".into();
    row.fill.exchange_order_id = "regular-order".into();
    row.fill.time = 152;
    row.client_order_id = "regular-client".into();
    row.bill_id = "regular-bill".into();
    owner
        .ingest_captured_fills(source_write_deadline(), key('a'), regular, conversion())
        .await
        .unwrap();
    for _ in 0..2 {
        assert!(matches!(
            owner
                .project_pending_fills(source_write_deadline(), key('a'), 1)
                .await,
            Err(StoreError::Invalid("FUTURES_LIFECYCLE_PROJECTION_REQUIRED"))
        ));
    }
    let mixed = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM fill_projection_pending",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM position_lots WHERE instrument_id='BTC-USDT-SWAP'",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM position_lots WHERE instrument_id='BTC-USDT-261225'",
                    [],
                    |row| row.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(mixed, (1, 1, 0));
    close(owner).await;
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn native_futures_history_pair_requires_original_owned_intent() {
    let root = std::env::temp_dir().join(format!(
        "okx-futures-pair-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_pair_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    initialize(&owner, 'b').await;
    let id = "BTC-USDT-261225:same-trade:same-order";
    let mut page = fills(Decimal::ZERO);
    page.partition = "FUTURES".into();
    page.cursor.stream_partition = "FUTURES".into();
    let row = &mut page.rows[0];
    row.instrument_type = "FUTURES".into();
    row.fill.instrument_id = "BTC-USDT-261225".into();
    row.fill.fill_id = id.into();
    row.futures_source = Some(crate::FuturesFillSource {
        reported_fill_pnl: "0".into(),
        reported_fill_time_ms: "150".into(),
        reported_timestamp_ms: "151".into(),
    });
    owner
        .ingest_captured_fills(source_write_deadline(), key('a'), page, conversion())
        .await
        .unwrap();
    assert!(matches!(
        owner
            .futures_history_fill(key('a'), id.into(), deadline())
            .await,
        Err(StoreError::Invalid("FUTURES_HISTORY_PAIR_UNAVAILABLE"))
    ));
    let mut page = bills(Decimal::ZERO);
    let row = &mut page.rows[0];
    row.instrument_id = "BTC-USDT-261225".into();
    row.futures_source = Some(crate::FuturesBillSource {
        instrument_type: "FUTURES".into(),
        margin_mode: "cross".into(),
        reported_size: "1".into(),
        reported_price: "100".into(),
        reported_pnl: "0".into(),
        reported_fee: "0".into(),
        reported_balance_change: "0".into(),
        reported_position_balance_change: String::new(),
        reported_position_balance: String::new(),
        reported_balance: String::new(),
    });
    owner
        .ingest_captured_bills(
            source_write_deadline(),
            key('b'),
            page.clone(),
            conversion(),
        )
        .await
        .unwrap();
    assert!(matches!(
        owner
            .futures_history_fill(key('a'), id.into(), deadline())
            .await,
        Err(StoreError::Invalid("FUTURES_HISTORY_PAIR_UNAVAILABLE"))
    ));
    owner
        .ingest_captured_bills(source_write_deadline(), key('a'), page, conversion())
        .await
        .unwrap();
    assert!(matches!(
        owner
            .futures_history_fill(key('a'), id.into(), deadline())
            .await,
        Err(StoreError::Invalid("FUTURES_HISTORY_OWNER_UNVERIFIED"))
    ));
    assert!(matches!(
        owner
            .futures_basis_candidate(
                key('a'),
                "BTC-USDT-261225".into(),
                crate::finance::FuturesPositionSide::Long,
                180,
                deadline(),
            )
            .await,
        Err(StoreError::Invalid("FUTURES_HISTORY_COVERAGE_UNPROVEN"))
    ));
    close(owner).await;
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn native_futures_sequence_commits_daily_resets_then_delivery_exactly_once() {
    verify_futures_settlement_sequence(crate::finance::FuturesPositionSide::Long).await;
}

#[tokio::test]
async fn native_futures_short_sequence_commits_daily_resets_then_delivery_exactly_once() {
    verify_futures_settlement_sequence(crate::finance::FuturesPositionSide::Short).await;
}

async fn verify_futures_settlement_sequence(direction: crate::finance::FuturesPositionSide) {
    use crate::finance::FuturesPositionSide;
    use crate::{
        AccountStore, CentralReceipt, Decision, FuturesBillSource, FuturesEventPriceKind,
        FuturesEventPriceSource, FuturesFillSource, FuturesLifecycleAddress, FuturesSourceRegion,
        IntentPlan, NewIntent,
    };

    // Independent price oracle: reverse price moves for Short while
    // retaining the exact same expected account cash and strategy PnL.
    let (position, entry, exit, open_subtype, close_subtype, delivery_subtype, sign) =
        match direction {
            FuturesPositionSide::Long => ("long", "buy", "sell", "3", "5", "112", Decimal::ONE),
            FuturesPositionSide::Short => ("short", "sell", "buy", "4", "6", "113", -Decimal::ONE),
        };
    let price = |long: i64, short: i64| {
        if direction == FuturesPositionSide::Long {
            long
        } else {
            short
        }
    };
    let close_price = Decimal::from(price(105, 95));
    let first_reset = price(90, 110);
    let second_reset = price(120, 80);
    let delivery_price = price(125, 75);

    let root = std::env::temp_dir().join(format!(
        "okx-futures-sequence-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_sequence_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    const INSTRUMENT: &str = "BTC-USDT-261225";
    // Test-only historical venue ACK fixture: use the original prepare
    // operation and seed its terminal order identity. This is not a test of
    // live reserve/POST authorization or a real venue observation.
    owner
        .submit(move |db| {
            let tx = db.transaction()?;
            let account = key('a');
            let scope = Some((INSTALLATION, account.as_str()));
            let definition = AccountStore::ensure_manual_instance_sql(&tx, scope, 110)?;
            let decision = Decision {
                decision_id: "sequence-decision".into(),
                instance_id: Some("manual".into()),
                decision_at: 110,
                input_digest: "input".into(),
                policy_revision: 1,
                code_version: "test".into(),
            };
            let intent = NewIntent {
                plan: IntentPlan {
                    strategy_definition_id: definition.definition_id,
                    strategy_definition_version: definition.version,
                    strategy_parameters_digest: definition.parameters_digest,
                    contract_value: Decimal::ONE,
                    inverse: false,
                    settlement_currency: "USDT".into(),
                    position_side: position.into(),
                    private_source_generation: 1,
                    operation: "open".into(),
                    side: entry.into(),
                    quantity: Decimal::from(2),
                    limit_price: Decimal::from(100),
                    stop_price: None,
                    strategy_instance: "manual".into(),
                    planned_loss_usd: Decimal::ONE,
                    source_generation: 1,
                },
                intent_id: "sequence-intent".into(),
                idempotency_key: "sequence-request".into(),
                request_hash: "request".into(),
                client_order_id: "same-client".into(),
                deadline: 145,
                plan_hash: "plan".into(),
                policy_revision: 1,
                risk_increase: true,
                instrument_id: INSTRUMENT.into(),
            };
            AccountStore::prepare_sql_transaction(&tx, scope, &decision, &intent)?;
            let mut close_decision = decision;
            close_decision.decision_id = "sequence-close-decision".into();
            close_decision.decision_at = 151;
            let mut close_intent = intent;
            close_intent.intent_id = "sequence-close-intent".into();
            close_intent.idempotency_key = "sequence-close-request".into();
            close_intent.client_order_id = "close-client".into();
            close_intent.request_hash = "close-request".into();
            close_intent.plan_hash = "close-plan".into();
            close_intent.deadline = 155;
            close_intent.risk_increase = false;
            close_intent.plan.operation = "close".into();
            close_intent.plan.side = exit.into();
            close_intent.plan.quantity = Decimal::ONE;
            close_intent.plan.limit_price = close_price;
            close_intent.plan.planned_loss_usd = Decimal::ZERO;
            AccountStore::prepare_sql_transaction(&tx, scope, &close_decision, &close_intent)?;
            AccountStore::reserve_sql_transaction(
                &tx,
                scope,
                &CentralReceipt {
                    reservation_key: "local:sequence-close-intent".into(),
                    account_key: account.clone(),
                    installation_id: INSTALLATION.into(),
                    instance_id: Some("manual".into()),
                    intent_id: close_intent.intent_id.clone(),
                    plan_hash: close_intent.plan_hash.clone(),
                    policy_revision: 1,
                    receipt_hash: "fixture-local-close".into(),
                    requested_loss_usd: Decimal::ZERO,
                    conversion_digest: "fixture-fx".into(),
                },
                152,
            )?;
            tx.execute(
                "UPDATE risk_receipts SET state='TERMINAL_PENDING_CENTRAL'
                 WHERE installation_id=?1 AND account_key=?2 AND intent_id='sequence-close-intent'",
                rusqlite::params![INSTALLATION, account],
            )?;
            let changed = tx.execute(
                "UPDATE intents SET state='FILLED',exchange_order_id='same-order'
                 WHERE installation_id=?1 AND account_key=?2 AND intent_id='sequence-intent'",
                rusqlite::params![INSTALLATION, account],
            )?;
            assert_eq!(changed, 1);
            let changed = tx.execute(
                "UPDATE intents SET state='FILLED',exchange_order_id='close-order',begin_post_at=153
                 WHERE installation_id=?1 AND account_key=?2 AND intent_id='sequence-close-intent'",
                rusqlite::params![INSTALLATION, account],
            )?;
            assert_eq!(changed, 1);
            tx.commit()?;
            Ok(())
        })
        .await
        .unwrap();
    let mut page = fills(Decimal::ZERO);
    page.partition = "FUTURES".into();
    page.cursor.stream_partition = "FUTURES".into();
    page.cursor.cursor.clear();
    let row = &mut page.rows[0];
    row.instrument_type = "FUTURES".into();
    row.fill.instrument_id = INSTRUMENT.into();
    row.fill.fill_id = format!("{INSTRUMENT}:same-trade:same-order");
    row.fill.qty = Decimal::from(2);
    row.fill.side = entry.into();
    row.position_side = position.into();
    row.sub_type = open_subtype.into();
    row.futures_source = Some(FuturesFillSource {
        reported_fill_pnl: "0".into(),
        reported_fill_time_ms: "150".into(),
        reported_timestamp_ms: "151".into(),
    });
    let mut opening_fill = page.clone();
    opening_fill.cursor.watermark = 152;
    let mut close_fill = page.rows[0].clone();
    close_fill.fill.fill_id = format!("{INSTRUMENT}:close-trade:close-order");
    close_fill.fill.trade_id = "close-trade".into();
    close_fill.fill.exchange_order_id = "close-order".into();
    close_fill.fill.qty = Decimal::ONE;
    close_fill.fill.price = close_price;
    close_fill.fill.side = exit.into();
    close_fill.fill.time = 156;
    close_fill.client_order_id = "close-client".into();
    close_fill.bill_id = "close-bill".into();
    close_fill.sub_type = close_subtype.into();
    close_fill.futures_source = Some(FuturesFillSource {
        reported_fill_pnl: "5".into(),
        reported_fill_time_ms: "156".into(),
        reported_timestamp_ms: "157".into(),
    });
    page.rows.push(close_fill);
    let complete_fills = page;
    owner
        .ingest_captured_fills(
            source_write_deadline(),
            key('a'),
            opening_fill,
            conversion(),
        )
        .await
        .unwrap();

    let mut page = bills(Decimal::ZERO);
    page.cursor.cursor.clear();
    let row = &mut page.rows[0];
    row.instrument_id = INSTRUMENT.into();
    row.bill_sub_type = open_subtype.into();
    row.futures_source = Some(FuturesBillSource {
        instrument_type: "FUTURES".into(),
        margin_mode: "cross".into(),
        reported_size: "2".into(),
        reported_price: "100".into(),
        reported_pnl: "0".into(),
        reported_fee: "0".into(),
        reported_balance_change: "0".into(),
        reported_position_balance_change: String::new(),
        reported_position_balance: String::new(),
        reported_balance: String::new(),
    });

    let mut opening_bill = page.clone();
    opening_bill.cursor.watermark = 152;
    owner
        .ingest_captured_bills(
            source_write_deadline(),
            key('a'),
            opening_bill,
            conversion(),
        )
        .await
        .unwrap();
    for partition in ["SPOT", "MARGIN", "SWAP", "OPTION"] {
        let mut complete = cursor("fills", partition);
        complete.cursor.clear();
        complete.watermark = 152;
        owner
            .ingest_source_page(
                source_write_deadline(),
                key('a'),
                crate::IngestPage {
                    cursor: Some(complete),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    // A real captured bill and the account snapshot at the same millisecond
    // are not strictly ordered. Preserve the refusal and the original facts.
    owner
        .project_account_nav(
            source_write_deadline(),
            key('a'),
            crate::AccountNavSnapshot {
                as_of: 151,
                generation: 1,
                source_version: "1:sequence-equal-cutoff".into(),
                source_ref: "sequence-equal-cutoff-snapshot".into(),
                equity_usd: Decimal::from(100),
                balances: vec![("USDT".into(), Decimal::from(100))],
                complete: true,
            },
        )
        .await
        .unwrap();
    let mut fx = conversion();
    fx.observed_at = 151;
    let equal_cutoff = crate::StrategyValuationEvidence {
        account_key: key('a'),
        account_nav_source: "sequence-equal-cutoff-snapshot".into(),
        as_of: 151,
        conversion: fx,
        venue_positions: vec![crate::ValuationPosition {
            instrument_id: INSTRUMENT.into(),
            signed_contracts: sign * Decimal::from(2),
            mark_price: Decimal::from(100),
        }],
    };
    let error = owner
        .reconcile_futures_active(source_write_deadline(), key('a'), equal_cutoff)
        .await
        .unwrap_err();
    assert_eq!(
        error.invalid_reason(),
        Some(crate::FuturesBillCutoffEvidence::REASON_CODE)
    );
    assert!(matches!(
        error,
        StoreError::FuturesBillCutoff(crate::FuturesBillCutoffEvidence {
            bill_at_ms: 151,
            snapshot_cutoff_ms: 151,
        })
    ));
    assert!(
        owner
            .active_lots(key('a'), INSTRUMENT.into(), deadline())
            .await
            .unwrap()
            .is_empty()
    );

    owner
        .project_account_nav(
            source_write_deadline(),
            key('a'),
            crate::AccountNavSnapshot {
                as_of: 152,
                generation: 1,
                source_version: "1:sequence-active".into(),
                source_ref: "sequence-active-snapshot".into(),
                equity_usd: Decimal::from(100),
                balances: vec![("USDT".into(), Decimal::from(100))],
                complete: true,
            },
        )
        .await
        .unwrap();
    let mut fx = conversion();
    fx.observed_at = 152;
    let mut active = crate::StrategyValuationEvidence {
        account_key: key('a'),
        account_nav_source: "sequence-active-snapshot".into(),
        as_of: 152,
        conversion: fx,
        venue_positions: vec![crate::ValuationPosition {
            instrument_id: INSTRUMENT.into(),
            signed_contracts: sign,
            mark_price: Decimal::from(100),
        }],
    };
    assert!(matches!(
        owner
            .reconcile_futures_active(source_write_deadline(), key('a'), active.clone())
            .await,
        Err(StoreError::Invalid("FUTURES_ACTIVE_POSITION_UNPROVEN"))
    ));
    active.venue_positions[0].signed_contracts = sign * Decimal::from(2);
    assert_eq!(
        owner
            .reconcile_futures_active(source_write_deadline(), key('a'), active.clone())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        owner
            .reconcile_futures_active(source_write_deadline(), key('a'), active)
            .await
            .unwrap(),
        0
    );
    let lots = owner
        .active_lots(key('a'), INSTRUMENT.into(), deadline())
        .await
        .unwrap();
    assert_eq!(lots.len(), 1);
    assert_eq!(lots[0].remaining_qty, Decimal::from(2));
    assert_eq!(lots[0].cost, Decimal::from(100));
    let mut before_reset_fills = complete_fills.clone();
    before_reset_fills.cursor.watermark = 158;
    owner
        .ingest_captured_fills(
            source_write_deadline(),
            key('a'),
            before_reset_fills,
            conversion(),
        )
        .await
        .unwrap();

    let mut close_bill = page.rows[0].clone();
    close_bill.bill_id = "close-bill".into();
    close_bill.client_order_id = "close-client".into();
    close_bill.order_id = "close-order".into();
    close_bill.trade_id = "close-trade".into();
    close_bill.bill_sub_type = close_subtype.into();
    close_bill.time = 157;
    close_bill.pnl = Some(Decimal::from(5));
    close_bill.balance_change = Some(Decimal::from(5));
    let source = close_bill.futures_source.as_mut().unwrap();
    source.reported_size = "1".into();
    source.reported_price = close_price.to_string();
    source.reported_pnl = "5".into();
    source.reported_balance_change = "5".into();
    page.rows.push(close_bill);
    let mut before_reset = page.clone();
    before_reset.cursor.watermark = 158;
    owner
        .ingest_captured_bills(
            source_write_deadline(),
            key('a'),
            before_reset,
            conversion(),
        )
        .await
        .unwrap();
    for partition in ["SPOT", "MARGIN", "SWAP", "OPTION"] {
        let mut complete = cursor("fills", partition);
        complete.cursor.clear();
        complete.watermark = 158;
        owner
            .ingest_source_page(
                source_write_deadline(),
                key('a'),
                crate::IngestPage {
                    cursor: Some(complete),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    owner
        .project_account_nav(
            source_write_deadline(),
            key('a'),
            crate::AccountNavSnapshot {
                as_of: 158,
                generation: 1,
                source_version: "1:sequence-reduced".into(),
                source_ref: "sequence-reduced-snapshot".into(),
                equity_usd: Decimal::from(105),
                balances: vec![("USDT".into(), Decimal::from(105))],
                complete: true,
            },
        )
        .await
        .unwrap();
    let mut fx = conversion();
    fx.observed_at = 158;
    let reduced = crate::StrategyValuationEvidence {
        account_key: key('a'),
        account_nav_source: "sequence-reduced-snapshot".into(),
        as_of: 158,
        conversion: fx,
        venue_positions: vec![crate::ValuationPosition {
            instrument_id: INSTRUMENT.into(),
            signed_contracts: sign,
            mark_price: close_price,
        }],
    };
    assert_eq!(
        owner
            .reconcile_futures_active(source_write_deadline(), key('a'), reduced.clone())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        owner
            .reconcile_futures_active(source_write_deadline(), key('a'), reduced)
            .await
            .unwrap(),
        0
    );
    let lots = owner
        .active_lots(key('a'), INSTRUMENT.into(), deadline())
        .await
        .unwrap();
    assert_eq!(lots.len(), 1);
    assert_eq!(lots[0].remaining_qty, Decimal::ONE);
    assert_eq!(lots[0].cost, Decimal::from(100));
    owner
        .ingest_captured_fills(
            source_write_deadline(),
            key('a'),
            complete_fills,
            conversion(),
        )
        .await
        .unwrap();

    let mut addresses = Vec::new();
    for (id, at, price, pnl, kind) in [
        (
            "daily-one",
            160,
            first_reset,
            -10,
            FuturesEventPriceKind::DailySettlement,
        ),
        (
            "daily-two",
            170,
            second_reset,
            30,
            FuturesEventPriceKind::DailySettlement,
        ),
        (
            "delivery",
            180,
            delivery_price,
            5,
            FuturesEventPriceKind::Delivery,
        ),
    ] {
        let pnl = Decimal::from(pnl);
        let mut row = page.rows[0].clone();
        row.bill_id = id.into();
        row.client_order_id.clear();
        row.order_id.clear();
        row.trade_id.clear();
        row.time = at + 1;
        row.pnl = Some(pnl);
        row.balance_change = Some(pnl);
        let detail = match kind {
            FuturesEventPriceKind::DailySettlement => {
                row.bill_type = "34".into();
                row.bill_sub_type = "355".into();
                serde_json::json!({"instId":INSTRUMENT,"settlePx":price.to_string()})
            }
            FuturesEventPriceKind::Delivery => {
                row.bill_type = "3".into();
                row.bill_sub_type = delivery_subtype.into();
                serde_json::json!({"insId":INSTRUMENT,"px":price.to_string(),"type":"delivery"})
            }
        };
        let source = row.futures_source.as_mut().unwrap();
        source.reported_size = "1".into();
        source.reported_pnl = pnl.to_string();
        source.reported_balance_change = pnl.to_string();
        source.reported_price = price.to_string();
        page.rows.push(row);
        let raw_response = serde_json::to_vec(&serde_json::json!({
            "code":"0","data":[{"ts":at.to_string(),"details":[detail]}]
        }))
        .unwrap();
        owner
            .record_futures_event_price(
                source_write_deadline(),
                key('a'),
                FuturesEventPriceSource {
                    kind,
                    region: FuturesSourceRegion::Global,
                    demo: false,
                    instrument_id: INSTRUMENT.into(),
                    event_at_ms: at,
                    price: Decimal::from(price),
                    http_status: 200,
                    transport_send_invocations: 1,
                    response_body_bytes: raw_response.len() as u64,
                    raw_response,
                },
            )
            .await
            .unwrap();
        addresses.push(FuturesLifecycleAddress {
            bill_id: id.into(),
            event_at_ms: at,
        });
        if kind == FuturesEventPriceKind::DailySettlement {
            let as_of = at + 2;
            let mut covered = page.clone();
            covered.cursor.watermark = as_of;
            let mut fx = conversion();
            fx.observed_at = as_of;
            owner
                .ingest_captured_bills(source_write_deadline(), key('a'), covered, fx.clone())
                .await
                .unwrap();
            for partition in ["SPOT", "MARGIN", "SWAP", "OPTION"] {
                let mut complete = cursor("fills", partition);
                complete.cursor.clear();
                complete.watermark = as_of;
                owner
                    .ingest_source_page(
                        source_write_deadline(),
                        key('a'),
                        crate::IngestPage {
                            cursor: Some(complete),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
            }
            let source = format!("sequence-reset:{at}");
            let equity = Decimal::from(if at == 160 { 95 } else { 125 });
            owner
                .project_account_nav(
                    source_write_deadline(),
                    key('a'),
                    crate::AccountNavSnapshot {
                        as_of,
                        generation: 1,
                        source_version: format!("1:sequence-reset:{at}"),
                        source_ref: source.clone(),
                        equity_usd: equity,
                        balances: vec![("USDT".into(), equity)],
                        complete: true,
                    },
                )
                .await
                .unwrap();
            let pending = owner
                .pending_futures_delivery(key('a'), deadline())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(pending.bills.len(), addresses.len());
            assert_eq!(pending.side, direction);
            let mut snapshot = crate::StrategyValuationEvidence {
                account_key: key('a'),
                account_nav_source: source,
                as_of,
                conversion: fx,
                venue_positions: vec![crate::ValuationPosition {
                    instrument_id: INSTRUMENT.into(),
                    signed_contracts: sign * Decimal::from(2),
                    mark_price: Decimal::from(price),
                }],
            };
            assert!(matches!(
                owner
                    .reconcile_futures_delivery(
                        source_write_deadline(),
                        key('a'),
                        FuturesSourceRegion::Global,
                        direction,
                        addresses.clone(),
                        snapshot.clone(),
                    )
                    .await,
                Err(StoreError::Invalid("FUTURES_TERMINAL_POSITION_UNPROVEN"))
            ));
            snapshot.venue_positions[0].signed_contracts = sign;
            for _ in 0..2 {
                assert_eq!(
                    owner
                        .reconcile_futures_delivery(
                            source_write_deadline(),
                            key('a'),
                            FuturesSourceRegion::Global,
                            direction,
                            addresses.clone(),
                            snapshot.clone(),
                        )
                        .await
                        .unwrap(),
                    0
                );
            }
            let lots = owner
                .active_lots(key('a'), INSTRUMENT.into(), deadline())
                .await
                .unwrap();
            assert_eq!(lots.len(), 1);
            assert_eq!(lots[0].remaining_qty, Decimal::ONE);
            assert_eq!(lots[0].cost, Decimal::from(price));
            assert!(
                owner
                    .pending_futures_delivery(key('a'), deadline())
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
    let mut unclassified = page.rows[0].clone();
    unclassified.bill_id = "unclassified-futures-event".into();
    unclassified.client_order_id.clear();
    unclassified.order_id.clear();
    unclassified.trade_id.clear();
    unclassified.bill_type = "99".into();
    unclassified.bill_sub_type = "999".into();
    unclassified.time = 159;
    let mut during_posting = unclassified.clone();
    during_posting.bill_id = "unclassified-during-posting".into();
    during_posting.time = 161;
    owner
        .ingest_captured_bills(source_write_deadline(), key('a'), page, conversion())
        .await
        .unwrap();
    let read = || {
        owner.futures_lifecycle_sequence_candidate(
            key('a'),
            FuturesSourceRegion::Global,
            direction,
            addresses.clone(),
            deadline(),
        )
    };
    // The existing local close proof accepts the exact native reduction
    // and its explicitly zero fee, but cannot release an unprojected lot.
    let close_proof = owner
        .submit(|db| {
            let tx = db.transaction()?;
            let account = key('a');
            let scope = (INSTALLATION, account.as_str());
            let proof = AccountStore::local_terminal_close_evidence_sql(
                &tx,
                Some(scope),
                "sequence-close-intent",
                "close-order",
                Decimal::ONE,
                157,
            )?;
            assert_eq!(proof.0, Decimal::ONE);
            assert_eq!(proof.1, 1);
            assert_eq!(proof.2, 1);
            assert_eq!(proof.3, Decimal::ZERO);
            AccountStore::record_local_close_terminal_evidence_sql(
                &tx,
                scope,
                "sequence-close-intent",
                "close-order",
                Decimal::ONE,
                157,
                200,
            )?;
            assert!(matches!(
                AccountStore::acknowledge_local_terminal_close_sql(
                    &tx,
                    Some(scope),
                    "sequence-close-intent",
                    "close-order",
                    Decimal::ONE,
                    157,
                    200,
                ),
                Err(StoreError::Invalid(
                    "LOCAL_CLOSE_FUTURES_POSITION_UNRECONCILED"
                ))
            ));
            // Keep the original terminal-delivery witness's independent
            // admission fixture unchanged: this rolled-back test transaction
            // is not a real local release.
            tx.rollback()?;
            Ok(proof.4)
        })
        .await
        .unwrap();
    assert_eq!(close_proof.len(), 64);
    let pending = owner
        .pending_futures_delivery(key('a'), deadline())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.instrument_id, INSTRUMENT);
    assert_eq!(pending.side, direction);
    assert_eq!(pending.bills.len(), 3);
    assert_eq!(pending.bills[0].0, "daily-one");
    assert_eq!(pending.bills[2].0, "delivery");
    let results = read().await.unwrap();
    assert_eq!(results.events.len(), 3);
    assert_eq!(results.projected_lots.len(), 1);
    assert_eq!(results.projected_lots[0].remaining_qty, Decimal::ZERO);
    assert_eq!(results.projected_lots[0].cost, Decimal::from(second_reset));
    assert_eq!(results.projected_fill_ids.len(), 2);
    assert_eq!(results.strategy_attribution.len(), 4);
    assert_eq!(results.strategy_entries.len(), 4);
    assert!(results.strategy_entries.iter().all(|entry| {
        entry.component == crate::finance::FUTURES_STRATEGY_PNL_COMPONENT
            && entry.currency == "USDT"
            && entry.instance_id.as_deref() == Some("manual")
            && entry.source_ref == entry.economic_event_key
            && entry.reverses_entry_id.is_none()
    }));
    let mut posting_times = results
        .strategy_entries
        .iter()
        .map(|entry| entry.time)
        .collect::<Vec<_>>();
    posting_times.sort_unstable();
    assert_eq!(posting_times, vec![157, 161, 171, 181]);
    let loss_candidates = results.strategy_loss_candidates(&conversion()).unwrap();
    assert_eq!(loss_candidates.len(), 1);
    assert_eq!(loss_candidates[0].amount, Decimal::from(10));
    assert_eq!(loss_candidates[0].economic_event_key, "bill:daily-one");
    let mut negative = results.strategy_entries[0].clone();
    negative.amount = Decimal::new(-12345678901, 10);
    let loss = crate::finance::futures_strategy_loss_candidate(&negative, &conversion())
        .unwrap()
        .unwrap();
    assert_eq!(loss.amount, Decimal::new(1234567891, 9));
    assert_eq!(loss.currency, "USD");
    assert_eq!(
        loss.component,
        crate::finance::FUTURES_STRATEGY_LOSS_COMPONENT
    );
    assert_eq!(loss.instance_id, negative.instance_id);
    assert_eq!(loss.economic_event_key, negative.economic_event_key);
    assert_eq!(loss.time, negative.time);
    let mut missing = conversion();
    missing.usd_per_currency.remove("USDT");
    assert!(matches!(
        crate::finance::futures_strategy_loss_candidate(&negative, &missing),
        Err(StoreError::Invalid("USD_CONVERSION_SOURCE_UNAVAILABLE"))
    ));
    assert!(matches!(
        owner
            .ingest_source_page(
                source_write_deadline(),
                key('a'),
                crate::IngestPage {
                    finance: vec![loss],
                    ..Default::default()
                },
            )
            .await,
        Err(StoreError::Invalid(
            "FUTURES_STRATEGY_WRITE_REQUIRES_RECONCILIATION"
        ))
    ));
    assert!(matches!(
        owner
            .ingest_source_page(
                source_write_deadline(),
                key('a'),
                crate::IngestPage {
                    finance: results.strategy_entries.clone(),
                    ..Default::default()
                },
            )
            .await,
        Err(StoreError::Invalid(
            "FUTURES_STRATEGY_WRITE_REQUIRES_RECONCILIATION"
        ))
    ));
    assert_eq!(
        results
            .strategy_attribution
            .iter()
            .map(|row| row.pnl)
            .sum::<Decimal>(),
        Decimal::from(30)
    );
    for (index, expected) in [-10, 30, 5].into_iter().enumerate() {
        let result = &results.events[index];
        assert_eq!(result.projection.venue_pnl, Decimal::from(expected));
        assert_eq!(result.projection.strategy_pnl, Decimal::from(expected));
        let allocated: Decimal = result.strategy_attribution.iter().map(|row| row.pnl).sum();
        assert_eq!(
            allocated,
            Decimal::from(if index == 0 { -5 } else { expected })
        );
        assert!(
            result
                .strategy_attribution
                .iter()
                .all(|row| row.instance_id == "manual")
        );
        if index == 0 {
            assert_eq!(result.prior_reductions.len(), 1);
            let reduction = &result.prior_reductions[0];
            assert_eq!(reduction.bill_id, "close-bill");
            assert_eq!(reduction.instance_id, "manual");
            assert_eq!(reduction.venue_pnl, Decimal::from(5));
            assert_eq!(reduction.strategy_pnl, Decimal::from(5));
        } else {
            assert!(result.prior_reductions.is_empty());
        }
        assert_eq!(result.projected_lots.len(), 1);
        let lot = &result.projected_lots[0];
        assert_eq!(lot.instance_id.as_deref(), Some("manual"));
        assert_eq!(lot.intent_id.as_deref(), Some("sequence-intent"));
        assert_eq!(lot.opened_at, 150);
        assert_eq!(
            lot.cost,
            Decimal::from([first_reset, second_reset, second_reset][index])
        );
        assert_eq!(
            lot.remaining_qty,
            if index == 2 {
                Decimal::ZERO
            } else {
                Decimal::ONE
            }
        );
        assert_eq!(
            result.projected_fill_ids.len(),
            if index == 0 { 2 } else { 0 }
        );
        assert_eq!(result.projection.lots[0].instance_id, "manual");
        assert_eq!(
            result.projection.lots[0].remaining_signed_qty,
            if index == 2 { Decimal::ZERO } else { sign }
        );
    }
    assert_eq!(read().await.unwrap(), results);
    assert!(matches!(
        owner
            .futures_lifecycle_candidate(
                key('a'),
                FuturesSourceRegion::Global,
                "daily-two".into(),
                direction,
                170,
                deadline(),
            )
            .await,
        Err(StoreError::Invalid("FUTURES_HISTORY_RESET_ANCHOR_REQUIRED"))
    ));
    let mut skipped = addresses.clone();
    skipped.remove(1);
    assert!(
        owner
            .futures_lifecycle_sequence_candidate(
                key('a'),
                FuturesSourceRegion::Global,
                direction,
                skipped,
                deadline(),
            )
            .await
            .is_err()
    );
    let counts = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM position_lots", [], |r| r.get(0))?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM fill_projection_pending",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM finance_entries WHERE component='REALIZED_PNL'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT amount FROM finance_totals WHERE component='REALIZED_PNL' AND currency='USDT'",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(counts, (1, 0, 4, "30".into()));
    let attributed = owner
        .submit(|db| {
            Ok(db.query_row::<i64, _, _>(
                "SELECT COUNT(*) FROM finance_entries
                 WHERE component='REALIZED_PNL' AND instance_id IS NOT NULL",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(attributed, 0);

    // Independent flat current-position fixture for the terminal operation.
    // The original quantity is corroborated by the captured delivery bill
    // and fill/bill replay, not inferred from this current flat snapshot.
    for partition in ["SPOT", "MARGIN", "SWAP", "OPTION"] {
        let mut complete = cursor("fills", partition);
        complete.cursor.clear();
        owner
            .ingest_source_page(
                source_write_deadline(),
                key('a'),
                crate::IngestPage {
                    cursor: Some(complete),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    owner
        .project_account_nav(
            source_write_deadline(),
            key('a'),
            crate::AccountNavSnapshot {
                as_of: 200,
                generation: 1,
                source_version: "1:sequence-flat".into(),
                source_ref: "sequence-flat-snapshot".into(),
                equity_usd: Decimal::from(130),
                balances: vec![("USDT".into(), Decimal::from(130))],
                complete: true,
            },
        )
        .await
        .unwrap();
    // Account cash is visible before terminal reconciliation, but cannot
    // authorize manual new risk until the original projection commits.
    let check_manual = || {
        owner.submit(|db| {
            let account = key('a');
            let scope = Some((INSTALLATION, account.as_str()));
            let risk = AccountStore::financial_risk_sql(db, scope, 200, None)?;
            let admission = AccountStore::check_financial_admission_sql(
                db,
                scope,
                &crate::FinancialAdmissionRequest {
                    daily_loss_limit_usd: Decimal::from(100),
                    max_drawdown_ratio: Decimal::ONE,
                    candidate_loss_usd: Decimal::ONE,
                    strategy_instance: "manual".into(),
                    strategy_limits: None,
                    record_risk_state: false,
                },
                200,
            );
            Ok((risk.nav_complete, admission))
        })
    };
    let (ready, admission) = check_manual().await.unwrap();
    assert!(!ready);
    assert!(matches!(
        admission,
        Err(StoreError::Invalid("FINANCIAL_SOURCE_INCOMPLETE_OR_STALE"))
    ));
    let evidence = crate::StrategyValuationEvidence {
        account_key: key('a'),
        account_nav_source: "sequence-flat-snapshot".into(),
        as_of: 200,
        conversion: conversion(),
        venue_positions: Vec::new(),
    };
    let mut nonflat = evidence.clone();
    nonflat.venue_positions.push(crate::ValuationPosition {
        instrument_id: INSTRUMENT.into(),
        signed_contracts: sign,
        mark_price: Decimal::from(delivery_price),
    });
    let apply = |evidence| {
        owner.reconcile_futures_delivery(
            source_write_deadline(),
            key('a'),
            FuturesSourceRegion::Global,
            direction,
            addresses.clone(),
            evidence,
        )
    };
    assert!(matches!(
        apply(nonflat).await,
        Err(StoreError::Invalid("FUTURES_TERMINAL_POSITION_UNPROVEN"))
    ));
    assert_eq!(apply(evidence.clone()).await.unwrap(), 0);
    let mut changed_fx = evidence.clone();
    changed_fx.conversion.source_digest = "e".repeat(64);
    changed_fx
        .conversion
        .usd_per_currency
        .insert("USDT".into(), Decimal::new(101, 2));
    assert_eq!(apply(changed_fx).await.unwrap(), 0);
    owner
        .submit(|db| {
            let tx = db.transaction()?;
            let account = key('a');
            for _ in 0..2 {
                AccountStore::acknowledge_local_terminal_close_sql(
                    &tx,
                    Some((INSTALLATION, &account)),
                    "sequence-close-intent",
                    "close-order",
                    Decimal::ONE,
                    157,
                    200,
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
        .unwrap();
    let (ready, admission) = check_manual().await.unwrap();
    assert!(ready);
    assert_eq!(admission.unwrap(), None);
    assert!(
        owner
            .pending_futures_delivery(key('a'), deadline())
            .await
            .unwrap()
            .is_none()
    );
    let committed = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM position_lots WHERE remaining_qty='0'",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM fill_projection_pending",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT amount FROM finance_totals WHERE component='REALIZED_PNL'
                     AND currency='USDT'",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT amount FROM instance_finance_totals WHERE instance_id='manual'
                     AND component='FUTURES_STRATEGY_PNL' AND currency='USDT'",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM finance_totals WHERE component='FUTURES_STRATEGY_PNL'",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT loss_usd FROM daily_losses WHERE scope_id='account'",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT loss_usd FROM daily_losses WHERE scope_id='strategy:manual'",
                    [],
                    |row| row.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT campaign_loss FROM account_policy WHERE account_key=?1",
                    [key('a')],
                    |row| row.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(
        committed,
        (
            1,
            0,
            "30".into(),
            "30".into(),
            0,
            "10".into(),
            "10".into(),
            "10".into(),
        )
    );

    // A genuine journal reversal is not another futures lifecycle bill.
    // The original immutable cash row remains present, but may no longer
    // authorize an attribution candidate after its money has been reversed.
    let original = owner
        .submit(|db| {
            Ok(db.query_row::<String, _, _>(
                "SELECT entry_id FROM finance_entries
                 WHERE economic_event_key='bill:daily-one' AND component='REALIZED_PNL'",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    let correction_key = "bill:daily-one-correction".to_owned();
    owner
        .ingest_source_page_with_usd(
            key('a'),
            crate::IngestPage {
                bills: vec![crate::Bill {
                    bill_id: "daily-one-correction".into(),
                    kind: "99:999".into(),
                    time: 190,
                    amount: Decimal::from(10),
                    currency: "USDT".into(),
                    economic_event_key: correction_key.clone(),
                }],
                finance: vec![crate::FinanceEntry {
                    entry_id: "daily-one-correction-pnl".into(),
                    economic_event_key: correction_key.clone(),
                    component: "REALIZED_PNL".into(),
                    allocation_leg: "account".into(),
                    amount: Decimal::from(10),
                    currency: "USDT".into(),
                    instance_id: None,
                    source_ref: correction_key,
                    time: 190,
                    reverses_entry_id: Some(original),
                }],
                ..Default::default()
            },
            conversion(),
        )
        .await
        .unwrap();
    assert!(matches!(
        read().await,
        Err(StoreError::Invalid("FUTURES_CASH_EVENT_CONFLICT"))
    ));

    // An unlinked, unsupported FUTURES bill remains evidence and invalidates
    // reconstruction instead of disappearing because no order references it.
    let mut next = cursor("bills", "account");
    next.cursor.clear();
    next.watermark = 201;
    owner
        .ingest_captured_bills(
            source_write_deadline(),
            key('a'),
            CapturedBillPage {
                cursor: next,
                rows: vec![unclassified],
            },
            conversion(),
        )
        .await
        .unwrap();
    let retained = owner
        .submit(|db| {
            Ok(db.query_row::<bool, _, _>(
                "SELECT EXISTS(SELECT 1 FROM futures_bill_sources
                 WHERE bill_id='unclassified-futures-event')",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert!(retained);
    assert!(matches!(
        read().await,
        Err(StoreError::Invalid("FUTURES_HISTORY_UNMATCHED_BILL"))
    ));
    let mut next = cursor("bills", "account");
    next.cursor.clear();
    next.watermark = 202;
    owner
        .ingest_captured_bills(
            source_write_deadline(),
            key('a'),
            CapturedBillPage {
                cursor: next,
                rows: vec![during_posting],
            },
            conversion(),
        )
        .await
        .unwrap();
    assert!(matches!(
        read().await,
        Err(StoreError::Invalid("FUTURES_LIFECYCLE_EVENT_AMBIGUOUS"))
    ));
    close(owner).await;
    std::fs::remove_dir_all(root).unwrap();
}

const DATED_CONTRACT: &str = "BTC-USDT-261225";

async fn prepare_historical_futures_entry(
    owner: &UnifiedFinanceHandle,
    label: char,
    cancelled: bool,
) {
    use crate::{
        AccountStore, CentralReceipt, Decision, EntryAdmissionEvidence, EntryQuoteEvidence,
        IntentPlan, NewIntent,
    };
    use sha2::{Digest, Sha256};
    // Test-only historical venue ACK fixture: use the original prepare
    // operation and seed its terminal order identity. This is not a test of
    // live reserve/POST authorization or a real venue observation.
    owner
        .submit(move |db| {
            let tx = db.transaction()?;
            let account = key(label);
            let scope = Some((INSTALLATION, account.as_str()));
            let definition = AccountStore::ensure_manual_instance_sql(&tx, scope, 110)?;
            let decision = Decision {
                decision_id: "sequence-decision".into(),
                instance_id: Some("manual".into()),
                decision_at: 110,
                input_digest: "input".into(),
                policy_revision: 1,
                code_version: "test".into(),
            };
            let intent = NewIntent {
                plan: IntentPlan {
                    strategy_definition_id: definition.definition_id,
                    strategy_definition_version: definition.version,
                    strategy_parameters_digest: definition.parameters_digest,
                    contract_value: Decimal::ONE,
                    inverse: false,
                    settlement_currency: "USDT".into(),
                    position_side: "long".into(),
                    private_source_generation: 1,
                    operation: "open".into(),
                    side: "buy".into(),
                    quantity: Decimal::from(2),
                    limit_price: Decimal::from(100),
                    stop_price: None,
                    strategy_instance: "manual".into(),
                    planned_loss_usd: Decimal::ONE,
                    source_generation: 1,
                },
                intent_id: "sequence-intent".into(),
                idempotency_key: "sequence-request".into(),
                request_hash: "request".into(),
                client_order_id: "same-client".into(),
                deadline: 145,
                plan_hash: "plan".into(),
                policy_revision: 1,
                risk_increase: true,
                instrument_id: DATED_CONTRACT.into(),
            };
            AccountStore::prepare_sql_transaction(&tx, scope, &decision, &intent)?;
            let quote = EntryQuoteEvidence {
                schema: "okx.entry-known-quote/v1".into(),
                account_key: account.clone(),
                installation_id: INSTALLATION.into(),
                intent_id: intent.intent_id.clone(),
                plan_hash: intent.plan_hash.clone(),
                policy_revision: 1,
                instrument_id: intent.instrument_id.clone(),
                quantity: intent.plan.quantity,
                limit_price: intent.plan.limit_price,
                contract_value: intent.plan.contract_value,
                fee_rate: Decimal::new(1, 3),
                maker_rate: "-0.0002".into(),
                taker_rate: "0.001".into(),
                fee_level: "Lv1".into(),
                fee_exchange_at: 115,
                usd_per_usdt: Decimal::ONE,
                notional_usdt: Decimal::from(200),
                fee_usdt: Decimal::new(2, 1),
                total_usdt: Decimal::new(2002, 1),
                total_usd: Decimal::new(2002, 1),
                fee_generation: format!(
                    "sha256:{:x}",
                    Sha256::digest(
                        serde_json::to_vec(&(
                            DATED_CONTRACT,
                            "fixture-reference",
                            "Lv1",
                            "-0.0002",
                            "0.001",
                            true,
                        ))
                        .unwrap()
                    )
                ),
                reference_generation: "fixture-reference".into(),
                fee_received_at: 115,
                conversion_digest: "b".repeat(64),
                conversion_received_at: 115,
                observed_at: 115,
            };
            let admission = EntryAdmissionEvidence {
                schema: "okx.entry-admission/v2".into(),
                account_key: account.clone(),
                installation_id: INSTALLATION.into(),
                intent_id: intent.intent_id.clone(),
                plan_hash: intent.plan_hash.clone(),
                quote_digest: format!("{:x}", Sha256::digest(serde_json::to_vec(&quote).unwrap())),
                admission_usd_per_usdt: Decimal::ONE,
                other_entry_costs_upper_usd: Decimal::ZERO,
                entry_upper_usd: quote.total_usd,
                entry_proof_digest: "f".repeat(64),
                observed_at: 115,
            };
            AccountStore::bind_entry_quote_sql(&tx, scope, &quote)?;
            AccountStore::bind_entry_admission_sql(&tx, scope, &admission)?;
            // Historical reservation/ACK fixture, not RiskBook authority.
            AccountStore::reserve_sql_transaction(
                &tx,
                scope,
                &CentralReceipt {
                    reservation_key: "sequence-reservation".into(),
                    account_key: account.clone(),
                    installation_id: INSTALLATION.into(),
                    instance_id: Some("manual".into()),
                    intent_id: intent.intent_id.clone(),
                    plan_hash: intent.plan_hash.clone(),
                    policy_revision: 1,
                    receipt_hash: "fixture-receipt".into(),
                    requested_loss_usd: Decimal::ONE,
                    conversion_digest: "fixture-fx".into(),
                },
                120,
            )?;
            // Historical ACK only: no production order admission is exercised here.
            let changed = tx.execute(
                "UPDATE intents SET state=?3,exchange_order_id='same-order',begin_post_at=140
                 WHERE installation_id=?1 AND account_key=?2 AND intent_id='sequence-intent'",
                rusqlite::params![
                    INSTALLATION,
                    account,
                    if cancelled { "CANCELLED" } else { "FILLED" }
                ],
            )?;
            assert_eq!(changed, 1);
            tx.commit()?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn native_futures_owned_entry_fee_uses_existing_financial_receipt() {
    use crate::{AccountStore, FuturesBillSource, FuturesFillSource};
    let root = std::env::temp_dir().join(format!(
        "okx-futures-entry-fee-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_fee_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    initialize(&owner, 'a').await;
    const INSTRUMENT: &str = DATED_CONTRACT;
    prepare_historical_futures_entry(&owner, 'a', false).await;

    let fee = Decimal::new(-1, 1);
    let mut fill_page = fills(fee);
    fill_page.partition = "FUTURES".into();
    fill_page.cursor.stream_partition = "FUTURES".into();
    fill_page.cursor.cursor.clear();
    let row = &mut fill_page.rows[0];
    row.instrument_type = "FUTURES".into();
    row.fill.instrument_id = INSTRUMENT.into();
    row.fill.fill_id = format!("{INSTRUMENT}:same-trade:same-order");
    row.futures_source = Some(FuturesFillSource {
        reported_fill_pnl: "0".into(),
        reported_fill_time_ms: "150".into(),
        reported_timestamp_ms: "151".into(),
    });
    owner
        .ingest_captured_fills(source_write_deadline(), key('a'), fill_page, conversion())
        .await
        .unwrap();

    let costs = || {
        owner.submit(|db| {
            let account = key('a');
            AccountStore::intent_fee_bill_evidence_sql(
                db,
                Some((INSTALLATION, &account)),
                "sequence-intent",
                200,
            )
        })
    };
    assert!(
        costs().await.is_err(),
        "a fill without its bill is not a cost proof"
    );

    let mut page = bills(fee);
    page.cursor.cursor.clear();
    let row = &mut page.rows[0];
    row.instrument_id = INSTRUMENT.into();
    row.futures_source = Some(FuturesBillSource {
        instrument_type: "FUTURES".into(),
        margin_mode: "cross".into(),
        reported_size: "1".into(),
        reported_price: "100".into(),
        reported_pnl: "0".into(),
        reported_fee: "-0.1".into(),
        reported_balance_change: "-0.1".into(),
        reported_position_balance_change: String::new(),
        reported_position_balance: String::new(),
        reported_balance: String::new(),
    });
    let mut wrong = page.clone();
    wrong.rows[0].futures_source.as_mut().unwrap().reported_fee = "-0.2".into();
    assert!(matches!(
        owner
            .ingest_captured_bills(source_write_deadline(), key('a'), wrong, conversion())
            .await,
        Err(StoreError::Invalid("FUTURES_BILL_SOURCE_AMOUNT_CONFLICT"))
    ));
    let mut missing = page.clone();
    missing.rows[0].futures_source = None;
    assert!(matches!(
        owner
            .ingest_captured_bills(source_write_deadline(), key('a'), missing, conversion())
            .await,
        Err(StoreError::Invalid("ENTRY_FUTURES_BILL_SOURCE_UNVERIFIED"))
    ));
    let mut foreign = page.clone();
    foreign.rows[0].futures_source.as_mut().unwrap().margin_mode = "isolated".into();
    assert!(matches!(
        owner
            .ingest_captured_bills(source_write_deadline(), key('a'), foreign, conversion())
            .await,
        Err(StoreError::Invalid("ENTRY_FUTURES_BILL_SOURCE_UNVERIFIED"))
    ));
    let before = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM bills", [], |r| r.get(0))?,
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM futures_bill_sources", [], |r| {
                    r.get(0)
                })?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM operation_receipts WHERE kind='ENTRY_ORDER_FEE_PROVEN'",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(before, (0, 0, 0));
    for _ in 0..2 {
        owner
            .ingest_captured_bills(
                source_write_deadline(),
                key('a'),
                page.clone(),
                conversion(),
            )
            .await
            .unwrap();
    }
    let evidence = costs().await.unwrap();
    assert_eq!(evidence.fill.filled_quantity, Decimal::ONE);
    assert_eq!(evidence.fill.gross_notional_usdt, Decimal::from(100));
    assert_eq!(evidence.conservative_verified_fee_usdt, Decimal::new(1, 1));
    assert_eq!(evidence.fill.reservation_key, "sequence-reservation");
    let repeat = costs().await.unwrap();
    assert_eq!(repeat.source_digest, evidence.source_digest);
    assert_eq!(repeat.fill.source_digest, evidence.fill.source_digest);
    let settled = owner
        .submit(|db| {
            let tx = db.transaction()?;
            let account = key('a');
            let scope = Some((INSTALLATION, account.as_str()));
            let partial = AccountStore::bind_partial_entry_settlement_sql(
                &tx,
                scope,
                "sequence-intent",
                151,
                Decimal::ONE,
                200,
            )?;
            let terminal = AccountStore::bind_terminal_entry_settlement_sql(
                &tx,
                scope,
                "sequence-intent",
                151,
                Decimal::ONE,
                200,
            )?;
            let repeat = AccountStore::bind_terminal_entry_settlement_sql(
                &tx,
                scope,
                "sequence-intent",
                151,
                Decimal::ONE,
                200,
            )?;
            assert_eq!(terminal, repeat);
            assert!(
                AccountStore::verify_native_entry_ack_sql(&tx, scope, &terminal, false).is_err()
            );
            tx.commit()?;
            Ok((partial, terminal))
        })
        .await
        .unwrap();
    assert_eq!(settled.0.cumulative_entry_usd, Decimal::new(1001, 1));
    assert_eq!(
        settled.1.cumulative_entry_usd,
        settled.0.cumulative_entry_usd
    );
    let committed = owner
        .submit(|db| {
            Ok((
                db.query_row::<i64, _, _>("SELECT COUNT(*) FROM futures_bill_sources", [], |r| {
                    r.get(0)
                })?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM operation_receipts WHERE kind='ENTRY_ORDER_FEE_PROVEN'
                     AND operation_id='entry-bill:sequence-intent:same-bill'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM operation_receipts WHERE kind='ENTRY_ORDER_FEE_INDEX'
                     AND operation_id='entry-bill-owner:same-bill'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT amount FROM finance_totals WHERE component='FEE' AND currency='USDT'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM finance_entries WHERE component='FEE'",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(committed, (1, 1, 1, "-0.1".into(), 1));

    // The same owned entry must remain usable after the first daily reset,
    // including an ordinary close before expiry. No simulated venue POST.
    use crate::finance::FuturesPositionSide;
    use crate::{
        Decision, FuturesEventPriceKind, FuturesEventPriceSource, FuturesLifecycleAddress,
        FuturesSourceRegion, NewIntent,
    };
    owner
        .submit(|db| {
            let tx = db.transaction()?;
            let account = key('a');
            let scope = Some((INSTALLATION, account.as_str()));
            let original =
                AccountStore::find_intent_sql(&tx, scope, "intent_id", "sequence-intent")?.unwrap();
            let mut plan = original.plan;
            plan.operation = "close".into();
            plan.side = "sell".into();
            plan.quantity = Decimal::ONE;
            plan.limit_price = Decimal::from(105);
            plan.planned_loss_usd = Decimal::ZERO;
            let decision = Decision {
                decision_id: "after-reset-decision".into(),
                instance_id: Some("manual".into()),
                decision_at: 211,
                input_digest: "after-reset".into(),
                policy_revision: 1,
                code_version: "test".into(),
            };
            let intent = NewIntent {
                plan,
                intent_id: "after-reset-intent".into(),
                idempotency_key: "after-reset-request".into(),
                request_hash: "after-reset-request".into(),
                client_order_id: "after-reset-client".into(),
                deadline: 219,
                plan_hash: "after-reset-plan".into(),
                policy_revision: 1,
                risk_increase: false,
                instrument_id: INSTRUMENT.into(),
            };
            AccountStore::prepare_sql_transaction(&tx, scope, &decision, &intent)?;
            tx.execute(
                "UPDATE intents SET state='FILLED',exchange_order_id='after-reset-order',
                 begin_post_at=215 WHERE installation_id=?1 AND account_key=?2
                 AND intent_id='after-reset-intent'",
                rusqlite::params![INSTALLATION, account],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
        .unwrap();

    let mut daily = page.rows[0].clone();
    daily.bill_id = "after-entry-daily".into();
    daily.client_order_id.clear();
    daily.order_id.clear();
    daily.trade_id.clear();
    daily.bill_type = "34".into();
    daily.bill_sub_type = "355".into();
    daily.time = 206;
    daily.fee = Some(Decimal::ZERO);
    daily.pnl = Some(Decimal::from(-10));
    daily.balance_change = daily.pnl;
    let native = daily.futures_source.as_mut().unwrap();
    native.reported_price = "90".into();
    native.reported_fee = "0".into();
    native.reported_pnl = "-10".into();
    native.reported_balance_change = "-10".into();
    let raw = serde_json::to_vec(&serde_json::json!({
        "code":"0","data":[{"ts":"205","details":[{"instId":INSTRUMENT,"settlePx":"90"}]}]
    }))
    .unwrap();
    owner
        .record_futures_event_price(
            source_write_deadline(),
            key('a'),
            FuturesEventPriceSource {
                kind: FuturesEventPriceKind::DailySettlement,
                region: FuturesSourceRegion::Global,
                demo: false,
                instrument_id: INSTRUMENT.into(),
                event_at_ms: 205,
                price: Decimal::from(90),
                http_status: 200,
                transport_send_invocations: 1,
                response_body_bytes: raw.len() as u64,
                raw_response: raw,
            },
        )
        .await
        .unwrap();

    let events = vec![FuturesLifecycleAddress {
        bill_id: daily.bill_id.clone(),
        event_at_ms: 205,
    }];
    let mut row = page.rows[0].clone();
    row.bill_id = "after-reset-close-bill".into();
    row.client_order_id = "after-reset-client".into();
    row.order_id = "after-reset-order".into();
    row.trade_id = "after-reset-trade".into();
    row.bill_sub_type = "5".into();
    row.time = 221;
    row.fee = Some(Decimal::ZERO);
    row.pnl = Some(Decimal::from(15));
    row.balance_change = row.pnl;
    let native = row.futures_source.as_mut().unwrap();
    native.reported_price = "105".into();
    native.reported_fee = "0".into();
    native.reported_pnl = "15".into();
    native.reported_balance_change = "15".into();
    let close_bill = row;
    for (as_of, bill, remaining, equity) in [
        (210, daily, Decimal::ONE, Decimal::new(899, 1)),
        (230, close_bill, Decimal::ZERO, Decimal::new(1049, 1)),
    ] {
        let mut fx = conversion();
        fx.observed_at = as_of;
        let mut fill_cursor = cursor("fills", "FUTURES");
        fill_cursor.cursor.clear();
        fill_cursor.watermark = as_of;
        let mut rows = Vec::new();
        if remaining == Decimal::ZERO {
            let mut row = fills(Decimal::ZERO).rows.remove(0);
            row.instrument_type = "FUTURES".into();
            row.fill.instrument_id = INSTRUMENT.into();
            row.fill.fill_id = format!("{INSTRUMENT}:after-reset-trade:after-reset-order");
            row.fill.trade_id = "after-reset-trade".into();
            row.fill.exchange_order_id = "after-reset-order".into();
            row.fill.time = 220;
            row.fill.price = Decimal::from(105);
            row.fill.side = "sell".into();
            row.client_order_id = "after-reset-client".into();
            row.bill_id = bill.bill_id.clone();
            row.sub_type = "5".into();
            row.futures_source = Some(FuturesFillSource {
                reported_fill_pnl: "15".into(),
                reported_fill_time_ms: "220".into(),
                reported_timestamp_ms: "221".into(),
            });
            rows.push(row);
        }
        owner
            .ingest_captured_fills(
                source_write_deadline(),
                key('a'),
                CapturedFillPage {
                    partition: "FUTURES".into(),
                    cursor: fill_cursor,
                    rows,
                },
                fx.clone(),
            )
            .await
            .unwrap();
        let mut bill_cursor = cursor("bills", "account");
        bill_cursor.cursor.clear();
        bill_cursor.watermark = as_of;
        owner
            .ingest_captured_bills(
                source_write_deadline(),
                key('a'),
                CapturedBillPage {
                    cursor: bill_cursor,
                    rows: vec![bill],
                },
                fx.clone(),
            )
            .await
            .unwrap();
        for partition in ["SPOT", "MARGIN", "SWAP", "OPTION"] {
            let mut complete = cursor("fills", partition);
            complete.cursor.clear();
            complete.watermark = as_of;
            owner
                .ingest_source_page(
                    source_write_deadline(),
                    key('a'),
                    crate::IngestPage {
                        cursor: Some(complete),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
        let source = format!("after-reset:{as_of}");
        owner
            .project_account_nav(
                source_write_deadline(),
                key('a'),
                crate::AccountNavSnapshot {
                    as_of,
                    generation: 1,
                    source_version: format!("1:{source}"),
                    source_ref: source.clone(),
                    equity_usd: equity,
                    balances: vec![("USDT".into(), equity)],
                    complete: true,
                },
            )
            .await
            .unwrap();
        let snapshot = crate::StrategyValuationEvidence {
            account_key: key('a'),
            account_nav_source: source,
            as_of,
            conversion: fx,
            venue_positions: if remaining == Decimal::ZERO {
                Vec::new()
            } else {
                vec![crate::ValuationPosition {
                    instrument_id: INSTRUMENT.into(),
                    signed_contracts: remaining,
                    mark_price: Decimal::from(90),
                }]
            },
        };
        let pending = owner
            .pending_futures_delivery(key('a'), deadline())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pending.bills.len(), 1);
        for expected in [1, 0] {
            assert_eq!(
                owner
                    .reconcile_futures_delivery(
                        source_write_deadline(),
                        key('a'),
                        FuturesSourceRegion::Global,
                        FuturesPositionSide::Long,
                        events.clone(),
                        snapshot.clone(),
                    )
                    .await
                    .unwrap(),
                expected
            );
        }
        let lots = owner
            .active_lots(key('a'), INSTRUMENT.into(), deadline())
            .await
            .unwrap();
        if remaining == Decimal::ZERO {
            assert!(lots.is_empty());
        } else {
            assert_eq!(lots.len(), 1);
            assert_eq!(lots[0].remaining_qty, remaining);
            assert_eq!(lots[0].cost, Decimal::from(90));
        }
    }
    let totals = owner
        .submit(|db| {
            Ok((
                db.query_row::<String, _, _>(
                    "SELECT amount FROM finance_totals WHERE component='REALIZED_PNL'
                     AND currency='USDT'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<String, _, _>(
                    "SELECT amount FROM instance_finance_totals WHERE instance_id='manual'
                     AND component='FUTURES_STRATEGY_PNL' AND currency='USDT'",
                    [],
                    |r| r.get(0),
                )?,
                db.query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM fill_projection_pending",
                    [],
                    |r| r.get(0),
                )?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(totals, ("5".into(), "5".into(), 0));
    close(owner).await;
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn native_dated_zero_fill_cancellation_requires_own_complete_history() {
    use crate::AccountStore;

    let root = std::env::temp_dir().join(format!(
        "okx-futures-zero-entry-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: INSTALLATION.into(),
            initialize_request_id: "initialize_futures_zero_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    for label in ['a', 'b'] {
        initialize(&owner, label).await;
        prepare_historical_futures_entry(&owner, label, true).await;
    }

    let prove = |label: char| {
        owner.submit(move |db| {
            let tx = db.transaction()?;
            let account = key(label);
            let proof = AccountStore::bind_terminal_entry_settlement_sql(
                &tx,
                Some((INSTALLATION, &account)),
                "sequence-intent",
                151,
                Decimal::ZERO,
                200,
            )?;
            tx.commit()?;
            Ok(proof)
        })
    };
    for label in ['a', 'b'] {
        let mut complete = cursor("fills", "SWAP");
        complete.cursor.clear();
        owner
            .ingest_source_page(
                source_write_deadline(),
                key(label),
                crate::IngestPage {
                    cursor: Some(complete),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut complete = cursor("bills", "account");
        complete.cursor.clear();
        owner
            .ingest_captured_bills(
                source_write_deadline(),
                key(label),
                CapturedBillPage {
                    cursor: complete,
                    rows: Vec::new(),
                },
                conversion(),
            )
            .await
            .unwrap();
    }
    assert!(matches!(
        prove('a').await,
        Err(StoreError::Invalid("ZERO_ENTRY_COVERAGE_UNPROVEN"))
    ));
    let mut incomplete = cursor("fills", "FUTURES");
    owner
        .ingest_captured_fills(
            source_write_deadline(),
            key('a'),
            CapturedFillPage {
                partition: "FUTURES".into(),
                cursor: incomplete.clone(),
                rows: Vec::new(),
            },
            conversion(),
        )
        .await
        .unwrap();
    assert!(matches!(
        prove('a').await,
        Err(StoreError::Invalid("ZERO_ENTRY_COVERAGE_UNPROVEN"))
    ));
    incomplete.cursor.clear();
    owner
        .ingest_captured_fills(
            source_write_deadline(),
            key('a'),
            CapturedFillPage {
                partition: "FUTURES".into(),
                cursor: incomplete,
                rows: Vec::new(),
            },
            conversion(),
        )
        .await
        .unwrap();
    let proof = prove('a').await.unwrap();
    assert_eq!(proof.cumulative_entry_usd, Decimal::ZERO);
    assert_eq!(proof.venue_filled_quantity, Decimal::ZERO);
    assert_eq!(proof.reservation_key, "sequence-reservation");
    assert_eq!(prove('a').await.unwrap(), proof);
    assert!(matches!(
        prove('b').await,
        Err(StoreError::Invalid("ZERO_ENTRY_COVERAGE_UNPROVEN"))
    ));
    let mut fill_page = fills(Decimal::ZERO);
    fill_page.partition = "FUTURES".into();
    fill_page.cursor.stream_partition = "FUTURES".into();
    fill_page.cursor.cursor.clear();
    fill_page.cursor.watermark = 201;
    let row = &mut fill_page.rows[0];
    row.instrument_type = "FUTURES".into();
    row.fill.instrument_id = DATED_CONTRACT.into();
    row.fill.fill_id = format!("{DATED_CONTRACT}:same-trade:same-order");
    row.futures_source = Some(crate::FuturesFillSource {
        reported_fill_pnl: "0".into(),
        reported_fill_time_ms: "150".into(),
        reported_timestamp_ms: "151".into(),
    });
    owner
        .ingest_captured_fills(source_write_deadline(), key('a'), fill_page, conversion())
        .await
        .unwrap();
    assert!(matches!(
        prove('a').await,
        Err(StoreError::Invalid("ZERO_ENTRY_MONEY_UNRECONCILED"))
    ));
    close(owner).await;
    std::fs::remove_dir_all(root).unwrap();
}
