use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(0);
fn request() -> NewFinanceInstallation {
    NewFinanceInstallation {
        installation_id: "installation_test".into(),
        initialize_request_id: "initialize_test_0001".into(),
        source_tree: "a".repeat(40),
    }
}
fn database() -> (std::path::PathBuf, Connection) {
    let root = std::env::temp_dir().join(format!(
        "okx-fresh-finance-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("finance.sqlite");
    let db = Connection::open(&path).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    db.pragma_update(None, "synchronous", "FULL").unwrap();
    db.pragma_update(None, "foreign_keys", "ON").unwrap();
    (path, db)
}
#[test]
fn risk_book_contract_new_installation_creation_and_current_reopen_are_not_an_import() {
    let (path, mut db) = database();
    let first = AccountStore::initialize_finance_installation(&mut db, &request()).unwrap();
    assert_eq!(first.initialize_request_id, "initialize_test_0001");
    assert_eq!(first.schema_version, 8);
    assert_eq!(first.storage_schema_version, 11);
    assert!(first.created_at_ms > 0);
    assert_eq!(
        db.query_row::<i64, _, _>(
            "SELECT COUNT(*) FROM sqlite_master WHERE name='finance_import_manifest'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row::<i64, _, _>("SELECT COUNT(*) FROM account_meta", [], |r| r.get(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row::<i64, _, _>("SELECT COUNT(*) FROM risk_meta", [], |r| r.get(0))
            .unwrap(),
        0
    );
    // A legitimate new account fact changes the current database. Inspection
    // must not compare these rows to an initial empty-content digest.
    db.execute("INSERT INTO account_meta VALUES(1,'okx:real:test','installation_test',2,1,'verified-source','connect_0001','release')",[]).unwrap();
    drop(db);
    let reopened = Connection::open(&path).unwrap();
    reopened.pragma_update(None, "foreign_keys", "ON").unwrap();
    let before = reopened.total_changes();
    assert_eq!(
        AccountStore::inspect_finance_installation(&reopened, "installation_test").unwrap(),
        first
    );
    assert_eq!(reopened.total_changes(), before);
    assert_eq!(
        reopened
            .query_row::<i64, _, _>("SELECT COUNT(*) FROM account_meta", [], |r| r.get(0))
            .unwrap(),
        1
    );
    assert!(AccountStore::inspect_finance_installation(&reopened, "another_installation").is_err());
    assert!(
        reopened
            .execute("DELETE FROM finance_installation", [])
            .is_err()
    );
    drop(reopened);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn risk_book_contract_new_installation_fee_and_late_guards_exist_before_first_receipt() {
    let (path, mut db) = database();
    let initialized = AccountStore::initialize_finance_installation(&mut db, &request()).unwrap();
    assert_eq!(initialized.schema_version, 8);
    assert_eq!(initialized.storage_schema_version, 11);
    let before = schema_digest(&db).unwrap();
    let guards: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name IN (
         'immutable_entry_fee_owner_update','immutable_entry_fee_owner_delete',
         'immutable_entry_late_update','immutable_entry_late_delete')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        guards, 4,
        "all late-money guards belong to canonical initialization"
    );
    // Schema-only fixture: exercise the immutable guards, not financial admission.
    db.execute("INSERT INTO account_meta VALUES(1,'okx:real:test','installation_test',2,1,'verified-source','connect_0001','release')",[]).unwrap();
    for kind in [
        "ENTRY_ORDER_FEE_PROVEN",
        "ENTRY_ORDER_FEE_INDEX",
        "ENTRY_LATE_SETTLEMENT_PROVEN",
        "ENTRY_LATE_SETTLED",
    ] {
        db.execute("INSERT INTO operation_receipts VALUES('installation_test','okx:real:test',?1,?1,'request','source',1)", [kind]).unwrap();
        for statement in [
            "UPDATE operation_receipts SET result_ref='changed' WHERE operation_id=?1",
            "DELETE FROM operation_receipts WHERE operation_id=?1",
        ] {
            let error = db.execute(statement, [kind]).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(if kind.starts_with("ENTRY_ORDER_FEE") {
                        "IMMUTABLE_ENTRY_FEE_OWNER"
                    } else {
                        "IMMUTABLE_LATE_ENTRY"
                    }),
                "{kind}: {error}"
            );
        }
    }
    assert_eq!(schema_digest(&db).unwrap(), before);
    assert_eq!(
        AccountStore::inspect_finance_installation(&db, "installation_test").unwrap(),
        initialized
    );
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
#[test]
fn risk_book_contract_new_installation_never_resets_existing_or_unknown_schema() {
    let (path, mut db) = database();
    let first = AccountStore::initialize_finance_installation(&mut db, &request()).unwrap();
    let mut conflict = request();
    conflict.initialize_request_id = "different_request_0001".into();
    assert!(matches!(
        AccountStore::initialize_finance_installation(&mut db, &conflict),
        Err(StoreError::Invalid(
            "FINANCE_INITIALIZATION_TARGET_NOT_EMPTY"
        ))
    ));
    assert_eq!(
        AccountStore::inspect_finance_installation(&db, "installation_test").unwrap(),
        first
    );
    db.execute("CREATE TABLE unknown_state(value TEXT)", [])
        .unwrap();
    assert!(matches!(
        AccountStore::inspect_finance_installation(&db, "installation_test"),
        Err(StoreError::Invalid("FINANCE_INSTALLATION_SCHEMA_MISMATCH"))
    ));
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    let (path, mut db) = database();
    db.execute("CREATE TABLE original_state(value TEXT)", [])
        .unwrap();
    db.execute("INSERT INTO original_state VALUES('preserved')", [])
        .unwrap();
    assert!(AccountStore::initialize_finance_installation(&mut db, &request()).is_err());
    assert_eq!(
        db.query_row::<String, _, _>("SELECT value FROM original_state", [], |r| r.get(0))
            .unwrap(),
        "preserved"
    );
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn risk_book_contract_prior_native_version_is_rejected_without_upgrade_or_reset() {
    let (path, mut db) = database();
    AccountStore::initialize_finance_installation(&mut db, &request()).unwrap();
    db.pragma_update(None, "user_version", 7).unwrap();
    let before = db.total_changes();
    assert!(matches!(
        AccountStore::inspect_finance_installation(&db, "installation_test"),
        Err(StoreError::Invalid("FINANCE_INSTALLATION_SCHEMA_MISMATCH"))
    ));
    assert!(AccountStore::initialize_finance_installation(&mut db, &request()).is_err());
    assert_eq!(db.total_changes(), before);
    assert_eq!(
        db.pragma_query_value::<i64, _>(None, "user_version", |r| r.get(0))
            .unwrap(),
        7
    );
    assert_eq!(
        db.query_row::<i64, _, _>("SELECT COUNT(*) FROM finance_installation", [], |r| r
            .get(0))
            .unwrap(),
        1
    );
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
#[test]
fn risk_book_contract_new_installation_rejects_bad_request_without_schema_side_effects() {
    let (path, mut db) = database();
    let mut bad = request();
    bad.source_tree = "not-a-source-tree".into();
    assert!(AccountStore::initialize_finance_installation(&mut db, &bad).is_err());
    assert_eq!(
        db.query_row::<i64, _, _>("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0))
            .unwrap(),
        0
    );
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

// This fixture constructs only the exact old native schema and original
// creation receipt. No new runtime path can create a v8 installation.
fn original_v8(db: &mut Connection) -> FinanceInstallationReceipt {
    let r = request();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    tx.execute_batch(DOMAIN_SCHEMA).unwrap();
    tx.execute_batch(INSTALLATION_SCHEMA).unwrap();
    tx.pragma_update(None, "application_id", FINANCE_APPLICATION_ID)
        .unwrap();
    tx.execute(
        "INSERT INTO finance_installation VALUES(1,?1,?2,?3,?4,1,8)",
        params![
            r.installation_id,
            r.initialize_request_id,
            r.request_sha256().unwrap(),
            r.source_tree
        ],
    )
    .unwrap();
    tx.execute("INSERT INTO account_meta VALUES(1,'okx:real:test','installation_test',2,1,'verified-source','connect_0001','release')", []).unwrap();
    tx.execute("INSERT INTO bills VALUES('installation_test','okx:real:test','old-bill','34:355',2,'1','USDT','bill:old-bill')", []).unwrap();
    let original = AccountStore::inspect_finance_schema(&tx, "installation_test", 8).unwrap();
    tx.commit().unwrap();
    original
}

#[test]
fn forward_native_migration_preserves_creation_receipt_and_original_bills() {
    let (path, mut db) = database();
    let original = original_v8(&mut db);
    assert_eq!(original.storage_schema_version, 8);
    assert!(AccountStore::inspect_finance_installation(&db, "installation_test").is_err());
    let verified = AccountStore::inspect_finance_upgrade_source(&db, "installation_test").unwrap();
    assert_eq!(original, verified);
    AccountStore::migrate_finance_installation(&mut db, "installation_test", &verified).unwrap();
    let current = AccountStore::inspect_finance_installation(&db, "installation_test").unwrap();
    assert_eq!(current.storage_schema_version, 11);
    assert_eq!(current.schema_version, original.schema_version);
    assert_eq!(current.request_sha256, original.request_sha256);
    assert_eq!(current.created_at_ms, original.created_at_ms);
    assert_eq!(
        db.query_row::<String, _, _>(
            "SELECT amount FROM bills WHERE bill_id='old-bill'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        "1"
    );
    for table in [
        "futures_bill_sources",
        "futures_event_prices",
        "futures_fill_sources",
    ] {
        assert_eq!(
            db.query_row::<i64, _, _>(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap(),
            0
        );
    }
    assert!(
        AccountStore::migrate_finance_installation(&mut db, "installation_test", &verified)
            .is_err()
    );
    drop(db);
    let reopened = Connection::open(&path).unwrap();
    reopened.pragma_update(None, "foreign_keys", "ON").unwrap();
    assert_eq!(
        AccountStore::inspect_finance_installation(&reopened, "installation_test").unwrap(),
        current
    );
    drop(reopened);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn interrupted_upgrade_and_unknown_schema_never_change_original_data() {
    let (path, mut db) = database();
    let original = original_v8(&mut db);
    {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        tx.execute_batch(V9_SCHEMA).unwrap();
        // An uncommitted DDL transaction is dropped before publication.
        assert_eq!(schema_digest(&tx).unwrap(), V9_SCHEMA_SHA256);
        tx.execute_batch(V10_SCHEMA).unwrap();
        assert_eq!(schema_digest(&tx).unwrap(), V10_SCHEMA_SHA256);
        tx.execute_batch(V11_SCHEMA).unwrap();
        assert_eq!(schema_digest(&tx).unwrap(), EXPECTED_SCHEMA_SHA256);
    }
    assert_eq!(
        AccountStore::inspect_finance_upgrade_source(&db, "installation_test").unwrap(),
        original
    );
    db.execute("CREATE TABLE unknown_state(value TEXT)", [])
        .unwrap();
    assert!(AccountStore::inspect_finance_upgrade_source(&db, "installation_test").is_err());
    assert!(
        AccountStore::migrate_finance_installation(&mut db, "installation_test", &original)
            .is_err()
    );
    assert_eq!(
        db.pragma_query_value::<i64, _>(None, "user_version", |r| r.get(0))
            .unwrap(),
        8
    );
    assert_eq!(
        db.query_row::<String, _, _>(
            "SELECT amount FROM bills WHERE bill_id='old-bill'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        "1"
    );
    assert_eq!(
        db.query_row::<i64, _, _>(
            "SELECT COUNT(*) FROM sqlite_master WHERE name='futures_bill_sources'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        0
    );
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn native_owner_upgrades_exact_v8_before_serving_current_receipts() {
    use crate::account_worker::UnifiedFinanceHandle;
    use std::time::{Duration, Instant};

    let (path, mut db) = database();
    let original = original_v8(&mut db);
    drop(db);
    let root = path.parent().unwrap().to_path_buf();
    let directory = root.join("finance");
    std::fs::create_dir(&directory).unwrap();
    let native_path = directory.join("finance.sqlite");
    std::fs::rename(&path, &native_path).unwrap();

    let owner = UnifiedFinanceHandle::open_native(root.clone(), "installation_test".into())
        .await
        .unwrap();
    let current = owner
        .installation_receipt(Instant::now() + Duration::from_secs(3))
        .await
        .unwrap();
    assert_eq!(current.storage_schema_version, 11);
    assert_eq!(current.request_sha256, original.request_sha256);
    assert_eq!(current.created_at_ms, original.created_at_ms);
    let mut terminated = owner.termination_signal();
    drop(owner);
    tokio::time::timeout(Duration::from_secs(3), terminated.wait_for(|done| *done))
        .await
        .unwrap()
        .unwrap();

    let reopened =
        Connection::open_with_flags(&native_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    reopened.pragma_update(None, "foreign_keys", "ON").unwrap();
    assert_eq!(
        AccountStore::inspect_finance_installation(&reopened, "installation_test").unwrap(),
        current
    );
    assert_eq!(
        reopened
            .query_row::<String, _, _>(
                "SELECT amount FROM bills WHERE bill_id='old-bill'",
                [],
                |r| r.get(0)
            )
            .unwrap(),
        "1"
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

// The immediately preceding native version retains its original price
// evidence and bill rows; a forward migration never fabricates old fills.
#[test]
fn forward_v9_preserves_original_source_evidence() {
    let (path, mut db) = database();
    original_v8(&mut db);
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    tx.execute_batch(V9_SCHEMA).unwrap();
    tx.execute(
        "INSERT INTO futures_bill_sources VALUES('installation_test','okx:real:test','old-bill','BTC-USDT-261225','FUTURES','cross','','','1','','1','','','')",
        [],
    ).unwrap();
    let raw = br#"{"code":"0","data":[{"ts":"2","details":[{"instId":"BTC-USDT-261225","settlePx":"100"}]}]}"#;
    let digest = format!("{:x}", Sha256::digest(raw));
    tx.execute(
        "INSERT INTO futures_event_prices VALUES('installation_test','global',0,'BTC-USDT-261225','DAILY_SETTLEMENT',2,'100',?1,?2,200)",
        params![digest, raw.as_slice()],
    ).unwrap();
    let old = AccountStore::inspect_finance_schema(&tx, "installation_test", 9).unwrap();
    tx.commit().unwrap();
    let verified = AccountStore::inspect_finance_upgrade_source(&db, "installation_test").unwrap();
    assert_eq!(verified, old);
    AccountStore::migrate_finance_installation(&mut db, "installation_test", &verified).unwrap();
    let current = AccountStore::inspect_finance_installation(&db, "installation_test").unwrap();
    assert_eq!(current.storage_schema_version, 11);
    assert_eq!(current.request_sha256, old.request_sha256);
    assert_eq!(
        db.query_row::<String, _, _>(
            "SELECT reported_pnl FROM futures_bill_sources WHERE bill_id='old-bill'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        "1"
    );
    assert_eq!(
        db.query_row::<i64, _, _>("SELECT COUNT(*) FROM futures_fill_sources", [], |r| r
            .get(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row::<(String, Vec<u8>), _, _>(
            "SELECT raw_sha256,raw_response FROM futures_event_prices",
            [],
            |r| Ok((r.get(0)?, r.get(1)?))
        )
        .unwrap(),
        (digest, raw.to_vec())
    );
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn forward_v10_preserves_contract_plan_and_disallows_mixed_product_fields() {
    let (path, mut db) = database();
    original_v8(&mut db);
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    tx.execute_batch(V9_SCHEMA).unwrap();
    tx.execute_batch(V10_SCHEMA).unwrap();
    tx.execute_batch(
        "INSERT INTO strategy_definition_versions VALUES
         ('installation_test','okx:real:test','manual','1','{}','params',2);
         INSERT INTO decisions VALUES
         ('installation_test','okx:real:test','decision',NULL,2,'inputs',1,'test');
         INSERT INTO intents(
          installation_id,account_key,intent_id,idempotency_key,request_hash,decision_id,
          state,revision,client_order_id,deadline,plan_hash,policy_revision,risk_increase,
          instrument_id,created_at,updated_at)
         VALUES('installation_test','okx:real:test','intent','request','body','decision',
          'PREPARED',0,'client',100,'original-plan-hash',1,1,'BTC-USDT-SWAP',2,2);
         INSERT INTO intent_plans VALUES(
          'installation_test','okx:real:test','intent','open','buy','2','100','95',
          'manual','10',7,'long',8,'0.01',0,'USDT','manual','1','params');",
    )
    .unwrap();
    let old = AccountStore::inspect_finance_schema(&tx, "installation_test", 10).unwrap();
    let scope = Some(("installation_test", "okx:real:test"));
    let old_plan = AccountStore::plan_sql(&tx, scope, "intent").unwrap();
    tx.commit().unwrap();
    AccountStore::migrate_finance_installation(&mut db, "installation_test", &old).unwrap();
    let current = AccountStore::inspect_finance_installation(&db, "installation_test").unwrap();
    assert_eq!(current.storage_schema_version, 11);
    assert_eq!(
        AccountStore::plan_sql(&db, scope, "intent").unwrap(),
        old_plan
    );
    assert_eq!(
        db.query_row::<String, _, _>("SELECT plan_hash FROM intents", [], |r| r.get(0))
            .unwrap(),
        "original-plan-hash"
    );
    let (product, cash): (String, Option<String>) = db
        .query_row("SELECT product,cash_plan FROM intent_plans", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(product, "contract");
    assert_eq!(cash, None);
    assert!(
        db.execute("UPDATE intent_plans SET quantity='3'", [])
            .is_err()
    );
    assert!(db.execute("DELETE FROM intent_plans", []).is_err());
    // Exercise actual table constraints inside a disposable transaction, not
    // a production SPOT intent or reservation.
    let tx = db.transaction().unwrap();
    tx.execute_batch("DROP TRIGGER immutable_plan_update")
        .unwrap();
    for invalid in [
        "UPDATE intent_plans SET product='spot',cash_plan='{}'",
        "UPDATE intent_plans SET contract_value=NULL",
        "UPDATE intent_plans SET cash_plan='{}'",
    ] {
        assert!(tx.execute(invalid, []).is_err());
    }
    tx.execute(
        "UPDATE intent_plans SET product='spot',cash_plan='{}',contract_value=NULL,
         inverse=NULL,position_side=NULL,settlement_currency=NULL,
         source_generation=NULL,private_source_generation=NULL",
        [],
    )
    .unwrap();
    // Roll back fixture-only mutation and dropped trigger.
    tx.rollback().unwrap();
    assert_eq!(
        AccountStore::inspect_finance_installation(&db, "installation_test").unwrap(),
        current
    );
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[test]
fn risk_book_contract_spot_plan_prepare_reopen_and_contract_fence() {
    use crate::risk::{CashSpotBuyInput, CashSpotBuyPlan, CashSpotOrderType, SpotBuyFeeCurrency};
    use crate::{CashSpotIntentPlan, CashSpotPlanSources, Decision, IntentState, NewIntent};
    use rust_decimal::Decimal;

    let (path, mut db) = database();
    AccountStore::initialize_finance_installation(&mut db, &request()).unwrap();
    let scope = ("installation_test", "okx:real:test");
    db.execute_batch(
        "INSERT INTO account_meta VALUES
         (1,'okx:real:test','installation_test',2,1,'verified-source','connect_0001','release');
         INSERT INTO strategy_definition_versions VALUES
         ('installation_test','okx:real:test','manual','1','{}','params',2);
         INSERT INTO strategy_instances VALUES
         ('installation_test','okx:real:test','manual','manual','1','{}',1,1,'100',NULL,'params');",
    )
    .unwrap();
    let purchase = CashSpotBuyPlan::calculate(
        "BTC-USDT",
        CashSpotOrderType::Fok,
        &CashSpotBuyInput {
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
        },
    )
    .unwrap();
    let decision = Decision {
        decision_id: "cash-decision".into(),
        instance_id: None,
        decision_at: 20,
        input_digest: "inputs".into(),
        policy_revision: 1,
        code_version: "test".into(),
    };
    let mut intent = NewIntent {
        plan: CashSpotIntentPlan {
            planned_loss_usd: purchase
                .initial_reservation_estimate(Decimal::from(95), 20, Decimal::from(101))
                .unwrap()
                .planned_loss_usd,
            purchase,
            strategy_instance: "manual".into(),
            strategy_definition_id: "manual".into(),
            strategy_definition_version: "1".into(),
            strategy_parameters_digest: "params".into(),
            stop_price: Decimal::from(95),
            max_slippage_bps: 20,
            effective_entry_cap_usd: Decimal::from(101),
            sources: CashSpotPlanSources {
                reference_generation: "reference".into(),
                fee_generation: "fee".into(),
                reference_received_at_ms: 10,
                quote_received_at_ms: 11,
                quote_exchange_at_ms: 10,
                funds_received_at_ms: 12,
                fee_received_at_ms: 13,
                fee_exchange_at_ms: 12,
                observed_at_ms: 14,
            },
        },
        intent_id: "cash-intent".into(),
        idempotency_key: "cash-request".into(),
        request_hash: "request".into(),
        client_order_id: "cashclient".into(),
        deadline: 100,
        plan_hash: String::new(),
        policy_revision: 1,
        risk_increase: true,
        instrument_id: "BTC-USDT".into(),
    };
    intent.plan_hash = intent.cash_plan_hash(scope.0, scope.1).unwrap();
    {
        let tx = db.transaction().unwrap();
        assert!(
            AccountStore::prepare_cash_spot_sql_transaction(&tx, scope, &decision, &intent)
                .unwrap()
        );
        assert!(
            !AccountStore::prepare_cash_spot_sql_transaction(&tx, scope, &decision, &intent)
                .unwrap()
        );
        let mut changed = intent.clone();
        changed.plan.stop_price = Decimal::from(94);
        assert!(matches!(
            AccountStore::prepare_cash_spot_sql_transaction(&tx, scope, &decision, &changed),
            Err(StoreError::Invalid("SPOT_INTENT_LOSS_MISMATCH"))
        ));
        changed.plan.planned_loss_usd = changed
            .plan
            .purchase
            .initial_reservation_estimate(Decimal::from(94), 20, Decimal::from(101))
            .unwrap()
            .planned_loss_usd;
        assert!(matches!(
            AccountStore::prepare_cash_spot_sql_transaction(&tx, scope, &decision, &changed),
            Err(StoreError::Invalid("SPOT_INTENT_PLAN_HASH_MISMATCH"))
        ));
        assert!(matches!(
            AccountStore::plan_sql(&tx, Some(scope), "cash-intent"),
            Err(StoreError::Invalid("CONTRACT_PLAN_REQUIRED"))
        ));
        assert!(matches!(
            AccountStore::find_intent_sql(&tx, Some(scope), "intent_id", "cash-intent"),
            Err(StoreError::Invalid("SPOT_EXECUTION_LIFECYCLE_NOT_READY"))
        ));
        assert_eq!(
            tx.query_row::<i64, _, _>("SELECT COUNT(*) FROM risk_receipts", [], |r| r.get(0))
                .unwrap(),
            0
        );
        // Test the actual SQL read of local peers, not an injected debit.
        let peer_read = |tx: &rusqlite::Transaction<'_>, currency, exclude| {
            AccountStore::cash_spot_peer_debits_sql(tx, scope, currency, 14, 30, exclude)
        };
        assert_eq!(
            peer_read(&tx, "USDT", None).unwrap().pending_quote_debit,
            Decimal::ZERO
        );
        // Fixture-only state changes, rolled back before commit. No live
        // reserve or post claim is manufactured by this witness.
        tx.execute_batch("SAVEPOINT peer_fixture").unwrap();
        for state in [
            "RESERVED",
            "POSTING",
            "UNKNOWN",
            "ACKNOWLEDGED",
            "PARTIALLY_FILLED",
        ] {
            tx.execute(
                "UPDATE intents SET state=?1 WHERE intent_id='cash-intent'",
                [state],
            )
            .unwrap();
            let held = peer_read(&tx, "USDT", None).unwrap();
            assert_eq!(held.pending_quote_debit, Decimal::from(100));
            assert_eq!(held.peer_count, 1);
            assert_eq!(
                peer_read(&tx, "EUR", None).unwrap().pending_quote_debit,
                Decimal::ZERO
            );
            assert_eq!(
                peer_read(&tx, "USDT", Some("cash-intent"))
                    .unwrap()
                    .peer_count,
                0
            );
        }
        tx.execute(
            "UPDATE intents SET state='FILLED',begin_post_at=20,updated_at=25",
            [],
        )
        .unwrap();
        assert_eq!(
            peer_read(&tx, "USDT", None).unwrap().pending_quote_debit,
            Decimal::from(100)
        );
        assert_eq!(
            AccountStore::cash_spot_peer_debits_sql(&tx, scope, "USDT", 26, 30, None)
                .unwrap()
                .pending_quote_debit,
            Decimal::ZERO
        );
        assert!(matches!(
            AccountStore::cash_spot_peer_debits_sql(&tx, scope, "USDT", 14, 5015, None),
            Err(StoreError::Invalid("SPOT_RESERVE_BALANCE_SOURCE_STALE"))
        ));
        tx.execute_batch("ROLLBACK TO peer_fixture; RELEASE peer_fixture")
            .unwrap();
        tx.commit().unwrap();
    }
    drop(db);
    let mut db = Connection::open(&path).unwrap();
    db.pragma_update(None, "foreign_keys", "ON").unwrap();
    let saved = AccountStore::read_cash_spot_intent_sql(&db, scope, "cash-request")
        .unwrap()
        .unwrap();
    assert_eq!(saved.plan, intent.plan);
    assert_eq!(saved.plan_hash, intent.plan_hash);
    assert_eq!(saved.state, IntentState::Prepared);
    assert_eq!(saved.exchange_order_id, None);
    assert!(
        AccountStore::read_cash_spot_intent_sql(&db, (scope.0, "another"), "cash-request")
            .unwrap()
            .is_none()
    );
    let tx = db.transaction().unwrap();
    tx.execute_batch("DROP TRIGGER immutable_plan_update")
        .unwrap();
    tx.execute("UPDATE intent_plans SET quantity='2'", [])
        .unwrap();
    assert!(matches!(
        AccountStore::read_cash_spot_intent_sql(&tx, scope, "cash-request"),
        Err(StoreError::Invalid("SPOT_INTENT_PLAN_COLUMN_MISMATCH"))
    ));
    tx.rollback().unwrap();
    drop(db);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}
