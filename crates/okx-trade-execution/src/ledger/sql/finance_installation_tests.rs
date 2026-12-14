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
    let account = format!("okx:real:{}", "a".repeat(64));
    let scope = ("installation_test", account.as_str());
    db.execute_batch(
        &"INSERT INTO account_meta VALUES
         (1,'okx:real:test','installation_test',2,1,'verified-source','connect_0001','release');
         INSERT INTO strategy_definition_versions VALUES
         ('installation_test','okx:real:test','manual','1','{}','params',2);
         INSERT INTO strategy_instances VALUES
         ('installation_test','okx:real:test','manual','manual','1','{}',1,1,'100',NULL,'params');"
            .replace("okx:real:test", &account),
    )
    .unwrap();
    let current = CashSpotBuyInput {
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
    let purchase =
        CashSpotBuyPlan::calculate("BTC-USDT", CashSpotOrderType::Fok, &current).unwrap();
    let decision = Decision {
        decision_id: "cash-decision".into(),
        instance_id: None,
        decision_at: 20,
        input_digest: "inputs".into(),
        policy_revision: 1,
        code_version: "test".into(),
    };
    let mut intent = NewIntent {
        plan: CashSpotIntentPlan::manual_buy(
            purchase,
            crate::StrategyDefinitionVersion {
                definition_id: "manual".into(),
                version: "1".into(),
                parameters: "{}".into(),
                parameters_digest: "params".into(),
                created_at: 2,
            },
            Decimal::from(95),
            20,
            Decimal::from(101),
            CashSpotPlanSources {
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
        )
        .unwrap(),
        intent_id: "cash-intent".into(),
        idempotency_key: "cash-request".into(),
        request_hash: "1".repeat(64),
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
        use crate::account_worker::{
            UnifiedFinanceWrite, UnifiedFinanceWriteReceipt,
            apply_original_unified_finance_transaction,
        };
        let prepare = |decision: &Decision, intent: &NewIntent<CashSpotIntentPlan>| {
            apply_original_unified_finance_transaction(
                &tx,
                scope.0,
                UnifiedFinanceWrite::PrepareCashSpot {
                    account: scope.1.into(),
                    decision: decision.clone(),
                    intent: Box::new(intent.clone()),
                },
            )
        };
        assert_eq!(
            prepare(&decision, &intent).unwrap(),
            UnifiedFinanceWriteReceipt::Prepared {
                inserted: true,
                intent_id: intent.intent_id.clone(),
            }
        );
        assert_eq!(
            prepare(&decision, &intent).unwrap(),
            UnifiedFinanceWriteReceipt::Prepared {
                inserted: false,
                intent_id: intent.intent_id.clone(),
            }
        );
        let mut replay = intent.clone();
        replay.intent_id = "recomputed-intent".into();
        replay.client_order_id = "recomputedclient".into();
        replay.plan_hash = replay.cash_plan_hash(scope.0, scope.1).unwrap();
        assert_eq!(
            prepare(&decision, &replay).unwrap(),
            UnifiedFinanceWriteReceipt::Prepared {
                inserted: false,
                intent_id: intent.intent_id.clone(),
            }
        );
        replay.request_hash = "2".repeat(64);
        replay.plan_hash = replay.cash_plan_hash(scope.0, scope.1).unwrap();
        assert!(matches!(
            prepare(&decision, &replay),
            Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT"))
        ));
        assert_eq!(
            tx.query_row::<i64, _, _>("SELECT COUNT(*) FROM intents", [], |r| r.get(0))
                .unwrap(),
            1
        );
        let mut changed = intent.clone();
        changed.plan.stop_price = Decimal::from(94);
        assert!(matches!(
            prepare(&decision, &changed),
            Err(StoreError::Invalid("SPOT_INTENT_LOSS_MISMATCH"))
        ));
        changed.plan.planned_loss_usd = changed
            .plan
            .purchase
            .initial_reservation_estimate(Decimal::from(94), 20, Decimal::from(101))
            .unwrap()
            .planned_loss_usd;
        assert!(matches!(
            prepare(&decision, &changed),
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
        // The original reserve-attempt writer must bind a typed cash buy,
        // without converting its immutable plan into a derivative contract.
        tx.execute_batch("SAVEPOINT cash_attempt").unwrap();
        assert!(matches!(
            AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "BUDGET_BOUND_BREACH",
                30,
                true,
            ),
            Err(StoreError::Invalid("SPOT_UNSENT_RESERVE_UNRESOLVED"))
        ));
        let marker =
            |key| AccountStore::mark_reserve_attempt_sql(&tx, Some(scope), "cash-intent", key, 30);
        marker("cash-reservation").unwrap();
        marker("cash-reservation").unwrap();
        assert!(matches!(
            marker("different-reservation"),
            Err(StoreError::Invalid("RESERVE_ATTEMPT_IDEMPOTENCY_CONFLICT"))
        ));
        let receipt = AccountStore::operation_sql(&tx, Some(scope), "risk-reserve:cash-intent")
            .unwrap()
            .unwrap();
        assert_eq!(receipt.kind, "RISK_RESERVE_ATTEMPT");
        assert_eq!(receipt.request_hash, intent.request_hash);
        assert_eq!(receipt.result_ref, "cash-reservation");
        assert_eq!(
            tx.query_row::<i64, _, _>("SELECT COUNT(*) FROM risk_receipts", [], |r| r.get(0))
                .unwrap(),
            0
        );
        assert!(
            AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "BUDGET_BOUND_BREACH",
                31,
                true,
            )
            .unwrap()
        );
        assert!(
            !AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "BUDGET_BOUND_BREACH",
                32,
                true,
            )
            .unwrap()
        );
        assert!(matches!(
            AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "DIFFERENT_REASON",
                32,
                true,
            ),
            Err(StoreError::Invalid("SPOT_UNSENT_RESERVE_UNRESOLVED"))
        ));
        let receipt = AccountStore::operation_sql(&tx, Some(scope), "risk-reserve:cash-intent")
            .unwrap()
            .unwrap();
        assert_eq!(receipt.kind, "RISK_RESERVE_DENIED");
        assert!(
            AccountStore::unsent_release_receipt_sql(&tx, Some(scope.0), scope.1, "cash-intent")
                .unwrap()
                .is_none()
        );
        tx.execute_batch("ROLLBACK TO cash_attempt; RELEASE cash_attempt")
            .unwrap();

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

        // A genuine joint RiskBook + AccountStore reserve in the same
        // SQLite writer. Both order budgets fit the campaign, but the
        // original signed-balance fixture cannot finance both purchases.
        tx.execute_batch("SAVEPOINT joint_cash_fixture").unwrap();
        tx.execute_batch(
            &"INSERT INTO account_policy(
              installation_id,account_key,singleton,revision,paused,campaign_id,campaign_limit,campaign_loss)
              VALUES('installation_test','okx:real:test',1,1,0,'cash-campaign','1000','0');
              INSERT INTO risk_meta(
              singleton,campaign_id,installation_id,policy_revision,generation,book_sequence,
              legacy_fenced,global_limit_usdt,global_reserved_usdt,loss_limit_usd,loss_consumed_usd,
              loss_reserved_usd,entry_limit_usd,entry_consumed_usd,entry_opening_consumed_usd,
              entry_reserved_usd,entry_bound_breach_usd)
              VALUES(1,'cash-campaign','installation_test',1,7,0,1,'1000','0','1000','0','0',
              '1000','0','0','0','0');
              INSERT INTO risk_policy_account(installation_id,campaign_id,account_key,limit_usdt,order_limit_usdt,entry_limit_usd) VALUES
              ('installation_test','cash-campaign','okx:real:test','1000','1000','1000');
              INSERT INTO risk_account_occupied(installation_id,campaign_id,account_key,reserved_usdt) VALUES
              ('installation_test','cash-campaign','okx:real:test','0');
              INSERT INTO risk_policy_strategy(installation_id,campaign_id,account_key,strategy_id,limit_usdt) VALUES
              ('installation_test','cash-campaign','okx:real:test','manual','1000');
              INSERT INTO risk_strategy_occupied(installation_id,campaign_id,account_key,strategy_id,reserved_usdt) VALUES
              ('installation_test','cash-campaign','okx:real:test','manual','0');"
                .replace("okx:real:test", &account),
        )
        .unwrap();
        tx.execute(
            "INSERT INTO risk_loss_source(
             installation_id,campaign_id,account_key,cumulative_loss_usd,source_digest)
             VALUES(?1,'cash-campaign',?2,'0',?3)",
            params![scope.0, scope.1, "d".repeat(64)],
        )
        .unwrap();
        let mut peer = intent.clone();
        peer.intent_id = "cash-peer".into();
        peer.idempotency_key = "cash-peer-request".into();
        peer.request_hash = "3".repeat(64);
        peer.client_order_id = "cashpeer".into();
        peer.plan_hash = peer.cash_plan_hash(scope.0, scope.1).unwrap();
        let mut peer_decision = decision.clone();
        peer_decision.decision_id = "peer-decision".into();
        assert!(matches!(
            prepare(&peer_decision, &peer).unwrap(),
            UnifiedFinanceWriteReceipt::Prepared { inserted: true, .. }
        ));
        use crate::risk::money::RiskAmount;
        let amt = |raw: &str| RiskAmount::parse(raw).unwrap();
        let census = crate::risk::VerifiedCensus {
            complete: true,
            generation: 7,
            source_digest: "d".repeat(64),
            generated_at_ms: 30,
            read_floor_ms: 14,
            occupied: std::collections::BTreeMap::from([(account.clone(), amt("0"))]),
            cumulative_loss_usd: std::collections::BTreeMap::from([(account.clone(), amt("0"))]),
        };
        let reserve = |order: &NewIntent<CashSpotIntentPlan>, sources: &CashSpotPlanSources| {
            let p = &order.plan;
            let (entry, loss) = p
                .purchase
                .native_usdt_reservation_amounts(
                    p.stop_price,
                    p.max_slippage_bps,
                    p.effective_entry_cap_usd,
                )
                .unwrap();
            let input = crate::risk::ReserveInput {
                venue: "okx".into(),
                uid: "a".repeat(64),
                run_id: "cash_run_01".into(),
                intent_id: order.intent_id.clone(),
                strategy_id: "manual".into(),
                instrument_id: order.instrument_id.clone(),
                plan_sha256: order.plan_hash.clone(),
                entry_proof_digest: "b".repeat(64),
                conversion_digest: "c".repeat(64),
                conversion_observed_at_ms: 14,
                conversion_rate: amt("1"),
                native_incarnation: "f".repeat(32),
                proposal: crate::risk::model::RiskProposal {
                    loss_usdt: loss.usdt.amount().clone(),
                    loss_usd: loss.usd.amount().clone(),
                    entry_upper_usd: entry.amount().clone(),
                },
                policy_revision: 1,
                now_ms: 30,
            };
            let receipt = crate::account_worker::native_reservation_receipt_sql(
                &tx,
                scope.0,
                "cash-campaign",
                &input,
            )
            .unwrap();
            assert_eq!(receipt.account_key, account);
            assert_eq!(receipt.plan_hash, order.plan_hash);
            assert_eq!(
                receipt.requested_loss_usd,
                loss.usd
                    .checked_canonical()
                    .unwrap()
                    .parse::<Decimal>()
                    .unwrap()
            );
            assert_eq!(
                receipt.receipt_hash,
                crate::account_worker::native_reservation_receipt_sql(
                    &tx,
                    scope.0,
                    "cash-campaign",
                    &input,
                )
                .unwrap()
                .receipt_hash
            );
            crate::risk::trial_cash_spot_reserve(
                &tx,
                scope.0,
                "cash-campaign",
                &input,
                &census,
                &receipt,
                (&current, sources),
            )
        };
        let mut sources = intent.plan.sources.clone();
        sources.funds_received_at_ms = 14;
        let mut changed = sources.clone();
        changed.fee_generation = "different-fee".into();
        assert_eq!(
            reserve(&intent, &changed),
            Err("SPOT_RESERVE_SOURCE_GENERATION_CHANGED")
        );
        changed = sources.clone();
        changed.quote_exchange_at_ms = 31;
        assert_eq!(
            reserve(&intent, &changed),
            Err("SPOT_RESERVE_PLAN_SOURCE_STALE")
        );
        changed = sources.clone();
        changed.quote_exchange_at_ms = 9;
        assert_eq!(
            reserve(&intent, &changed),
            Err("SPOT_RESERVE_SOURCE_TIME_REGRESSION")
        );
        assert_eq!(
            tx.query_row::<i64, _, _>("SELECT COUNT(*) FROM risk_receipts", [], |r| r.get(0))
                .unwrap(),
            0
        );
        let (contracts, cash, pending) =
            AccountStore::census_intents_sql(&tx, scope, 16, 30, None).unwrap();
        assert!(contracts.is_empty() && pending.is_empty());
        assert_eq!(cash.len(), 2);
        assert!(cash.iter().all(|entry| entry.reservation.is_none()));
        assert_eq!(reserve(&intent, &sources), Ok(false));
        assert_eq!(reserve(&intent, &sources), Ok(true));
        let (contracts, cash, pending) =
            AccountStore::census_intents_sql(&tx, scope, 16, 30, None).unwrap();
        assert!(contracts.is_empty() && pending.is_empty());
        assert_eq!(cash.len(), 2);
        assert_eq!(cash[0].intent.intent_id, "cash-intent");
        assert_eq!(cash[0].intent.state, IntentState::Reserved);
        assert!(cash[0].reservation.is_some());
        // A reserve denial cannot erase the original joint HELD records.
        assert!(matches!(
            AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "BUDGET_BOUND_BREACH",
                31,
                true,
            ),
            Err(StoreError::Invalid("SPOT_UNSENT_RESERVE_UNRESOLVED"))
        ));
        assert_eq!(cash[1].intent.state, IntentState::Prepared);
        assert!(cash[1].reservation.is_none());
        assert_eq!(
            reserve(&peer, &sources),
            Err("SPOT_RESERVE_OWN_FUNDS_INSUFFICIENT")
        );
        assert_eq!(
            tx.query_row::<i64, _, _>("SELECT COUNT(*) FROM risk_entries", [], |r| r.get(0))
                .unwrap(),
            1
        );
        assert_eq!(
            tx.query_row::<i64, _, _>("SELECT COUNT(*) FROM risk_receipts", [], |r| r.get(0))
                .unwrap(),
            1
        );
        assert_eq!(
            tx.query_row::<String, _, _>(
                "SELECT state FROM intents WHERE intent_id='cash-peer'",
                [],
                |r| r.get(0)
            )
            .unwrap(),
            "PREPARED"
        );
        assert_eq!(
            tx.query_row::<String, _, _>(
                "SELECT entry_reserved_usd FROM risk_meta WHERE campaign_id='cash-campaign'",
                [],
                |r| r.get(0)
            )
            .unwrap(),
            intent
                .plan
                .purchase
                .modeled_total_cost_usd()
                .normalize()
                .to_string()
        );
        // Recorded zero-fill cancellation: the same reserved plan and
        // original terminal settlement, with no economic event to charge.
        tx.execute_batch(
            "SAVEPOINT cash_zero_fill;
             UPDATE intents SET state='POSTING',begin_post_at=35
             WHERE intent_id='cash-intent';
             UPDATE risk_receipts SET state='POSTED' WHERE intent_id='cash-intent';",
        )
        .unwrap();
        tx.execute(
            "UPDATE risk_entries SET state='POSTED',post_authorized_at_ms=35,
             post_sequence=book_sequence+1,post_proof_digest=?1,post_source_digest=?2
             WHERE intent_id='cash-intent'",
            params!["a".repeat(64), "b".repeat(64)],
        )
        .unwrap();
        AccountStore::record_order_readback_sql(
            &tx,
            Some(scope),
            "cash-intent",
            "zero-cash-order",
            IntentState::Cancelled,
            Decimal::ZERO,
            42,
        )
        .unwrap();
        for (source, partition) in [("fills", "SPOT"), ("bills", "account")] {
            AccountStore::upsert_source_cursor_sql(
                &tx,
                Some(scope),
                &crate::SourceCursor {
                    source: source.into(),
                    stream_partition: partition.into(),
                    cursor: String::new(),
                    watermark: 45,
                    generation: 1,
                    coverage_gaps: String::new(),
                },
            )
            .unwrap();
        }
        let zero = AccountStore::bind_terminal_entry_settlement_sql(
            &tx,
            Some(scope),
            "cash-intent",
            42,
            Decimal::ZERO,
            45,
        )
        .unwrap();
        assert_eq!(zero.cumulative_entry_usd, Decimal::ZERO);
        assert_eq!(
            zero,
            AccountStore::bind_terminal_entry_settlement_sql(
                &tx,
                Some(scope),
                "cash-intent",
                42,
                Decimal::ZERO,
                45,
            )
            .unwrap()
        );
        // A terminal zero-fill proof alone must not authorize the release census.
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 46, None).is_err());
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 46, Some("cash-intent")).is_err());
        // The recorded fixture above explicitly stages POST evidence. Bring
        // the campaign sequence to that staged claim, then use the real
        // outcome, settlement and terminal release transactions.
        tx.execute(
            "UPDATE risk_meta SET book_sequence=book_sequence+1 WHERE campaign_id='cash-campaign'",
            [],
        )
        .unwrap();
        crate::risk::reconcile_outcome_unified_native(&tx, scope.0, scope.1, "cash-intent")
            .unwrap();
        let sequence = || {
            let stored: i64 = tx
                .query_row(
                    "SELECT book_sequence FROM risk_meta WHERE campaign_id='cash-campaign'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            u64::try_from(stored).unwrap()
        };
        let settled = apply_original_unified_finance_transaction(
            &tx,
            scope.0,
            UnifiedFinanceWrite::SettleBoundEntry {
                request: crate::account_worker::UnifiedFinanceBoundSettlement {
                    campaign: "cash-campaign".into(),
                    reservation_key: zero.reservation_key.clone(),
                    plan_sha256: zero.plan_hash.clone(),
                    expected_sequence: sequence(),
                    cumulative_entry_usd: "0".into(),
                    settlement_revision: zero.settlement_revision,
                    source_digest: zero.source_digest.clone(),
                },
            },
        )
        .unwrap();
        assert!(matches!(
            settled,
            UnifiedFinanceWriteReceipt::BoundEntrySettled(ref receipt)
                if receipt.cumulative_entry_usd == "0"
        ));
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 46, None).is_err());
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 46, Some("cash-peer")).is_err());
        let (_, cash, _) =
            AccountStore::census_intents_sql(&tx, scope, 16, 46, Some("cash-intent")).unwrap();
        assert_eq!(cash[0].terminal_release.as_ref(), Some(&zero));
        assert!(cash[0].flat_close_digest.is_none());
        let input = crate::risk::TerminalResolveInput {
            account: account.clone(),
            intent: "cash-intent".into(),
            reservation: zero.reservation_key.clone(),
            plan_sha256: zero.plan_hash.clone(),
            generation: 7,
            expected_sequence: sequence(),
            now_ms: 48,
            census: crate::risk::VerifiedCensus {
                generated_at_ms: 47,
                read_floor_ms: 46,
                ..census.clone()
            },
        };
        let resolve = || {
            apply_original_unified_finance_transaction(
                &tx,
                scope.0,
                UnifiedFinanceWrite::ResolveTerminal {
                    campaign: "cash-campaign".into(),
                    input: input.clone(),
                },
            )
            .unwrap()
        };
        assert!(matches!(
            resolve(),
            UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::TerminalReleased {
                replayed: false,
                ..
            })
        ));
        let released_sequence = sequence();
        assert!(matches!(
            resolve(),
            UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::TerminalReleased {
                replayed: true,
                ..
            })
        ));
        assert_eq!(sequence(), released_sequence);
        assert!(
            !AccountStore::record_order_readback_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "zero-cash-order",
                IntentState::Cancelled,
                Decimal::ZERO,
                49,
            )
            .unwrap()
        );
        let totals: (String, String, String, String) = tx
            .query_row(
                "SELECT global_reserved_usdt,loss_reserved_usd,entry_reserved_usd,entry_consumed_usd
                 FROM risk_meta WHERE campaign_id='cash-campaign'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(totals, ("0".into(), "0".into(), "0".into(), "0".into()));
        tx.execute_batch("ROLLBACK TO cash_zero_fill; RELEASE cash_zero_fill")
            .unwrap();

        // Isolated recorded-source fixture: no actual send capability.
        // Before POST the same signed execution must not attach to this plan.
        tx.execute_batch("SAVEPOINT cash_recorded_fill").unwrap();
        let capture = crate::CapturedFillPage {
            partition: "SPOT".into(),
            cursor: crate::SourceCursor {
                source: "fills".into(),
                stream_partition: "SPOT".into(),
                cursor: String::new(),
                watermark: 45,
                generation: 1,
                coverage_gaps: String::new(),
            },
            rows: vec![crate::CapturedFill {
                client_order_id: intent.client_order_id.clone(),
                bill_id: "cash-buy-bill".into(),
                instrument_type: "SPOT".into(),
                sub_type: "1".into(),
                position_side: String::new(),
                futures_source: None,
                fill: crate::Fill {
                    fill_id: "BTC-USDT:trade-1:order-1".into(),
                    instrument_id: "BTC-USDT".into(),
                    trade_id: "trade-1".into(),
                    exchange_order_id: "order-1".into(),
                    intent_id: None,
                    time: 40,
                    qty: Decimal::new(1, 1),
                    price: Decimal::from(100),
                    fee: Decimal::new(-1, 4),
                    currency: "BTC".into(),
                    side: "buy".into(),
                },
            }],
        };
        assert!(matches!(
            AccountStore::bind_captured_fills_sql(&tx, Some(scope), &capture),
            Err(StoreError::Invalid("SPOT_MANAGED_FILL_POST_UNPROVEN"))
        ));
        tx.execute_batch(
            "UPDATE intents SET state='POSTING',begin_post_at=35
             WHERE intent_id='cash-intent';
             UPDATE risk_receipts SET state='POSTED' WHERE intent_id='cash-intent';",
        )
        .unwrap();
        AccountStore::record_outcome_sql_transaction(
            &tx,
            Some(scope),
            "cash-intent",
            IntentState::Unknown,
            None,
            "exchange-post-outcome-unknown",
            36,
        )
        .unwrap();
        let page = AccountStore::bind_captured_fills_sql(&tx, Some(scope), &capture).unwrap();
        assert_eq!(page.fills[0].intent_id.as_deref(), Some("cash-intent"));
        let bill_page = crate::CapturedBillPage {
            cursor: crate::SourceCursor {
                source: "bills".into(),
                stream_partition: "account".into(),
                cursor: String::new(),
                watermark: 45,
                generation: 1,
                coverage_gaps: String::new(),
            },
            rows: vec![crate::CapturedBill {
                bill_id: "cash-buy-bill".into(),
                client_order_id: intent.client_order_id.clone(),
                order_id: "order-1".into(),
                instrument_id: "BTC-USDT".into(),
                trade_id: "trade-1".into(),
                bill_type: "2".into(),
                bill_sub_type: "1".into(),
                currency: "BTC".into(),
                time: 40,
                fee: Some(Decimal::new(-1, 4)),
                pnl: None,
                balance_change: Some(Decimal::new(999, 4)),
                futures_source: None,
            }],
        };
        let billed = AccountStore::bind_captured_bills_sql(&tx, Some(scope), &bill_page).unwrap();
        assert_eq!(billed.finance.len(), 1);
        assert!(billed.entry_order_fee_links.is_empty());
        assert_eq!(
            billed.finance[0].economic_event_key,
            page.finance[0].economic_event_key
        );
        assert_eq!(billed.finance[0].amount, page.finance[0].amount);
        assert_eq!(billed.finance[0].currency, "BTC");
        let mut principal = bill_page.clone();
        principal.rows[0].fee = None;
        let principal =
            AccountStore::bind_captured_bills_sql(&tx, Some(scope), &principal).unwrap();
        assert!(principal.finance.is_empty());
        assert_eq!(principal.bills[0].amount, Decimal::new(999, 4));
        AccountStore::record_source_fills_sql(&tx, Some(scope), &page.fills).unwrap();
        AccountStore::record_spot_fill_sources_sql(&tx, scope.0, scope.1, &capture, 45).unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &capture.cursor).unwrap();
        assert!(matches!(
            AccountStore::record_outcome_sql_transaction(
                &tx,
                Some(scope),
                "cash-intent",
                IntentState::Acknowledged,
                Some("foreign-order"),
                "exchange-ack",
                41,
            ),
            Err(StoreError::Invalid(
                "SPOT_ORDER_READBACK_FILL_IDENTITY_CONFLICT"
            ))
        ));
        assert!(matches!(
            AccountStore::record_order_readback_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "foreign-order",
                IntentState::PartiallyFilled,
                Decimal::new(1, 1),
                41,
            ),
            Err(StoreError::Invalid(
                "SPOT_ORDER_READBACK_FILL_IDENTITY_CONFLICT"
            ))
        ));
        assert!(matches!(
            AccountStore::record_order_readback_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "order-1",
                IntentState::Acknowledged,
                Decimal::ZERO,
                41,
            ),
            Err(StoreError::Invalid("SPOT_ORDER_READBACK_FILL_REGRESSION"))
        ));
        AccountStore::record_order_readback_sql(
            &tx,
            Some(scope),
            "cash-intent",
            "order-1",
            IntentState::PartiallyFilled,
            Decimal::new(1, 1),
            41,
        )
        .unwrap();
        let cost = AccountStore::intent_fill_cost_evidence_sql(&tx, Some(scope), "cash-intent", 45)
            .unwrap();
        assert_eq!(cost.filled_quantity, Decimal::new(1, 1));
        assert_eq!(cost.gross_notional_usdt, Decimal::from(10));
        assert_eq!(cost.conservative_fee_usdt, Decimal::new(1, 2));
        assert_eq!(
            cost,
            AccountStore::intent_fill_cost_evidence_sql(&tx, Some(scope), "cash-intent", 45)
                .unwrap()
        );
        // The raw fill alone cannot prove independent fee billing.
        assert!(matches!(
            AccountStore::intent_fee_bill_evidence_sql(&tx, Some(scope), "cash-intent", 45),
            Err(StoreError::Invalid("ENTRY_BILLS_COVERAGE_UNPROVEN"))
        ));
        AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &page).unwrap();
        AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &billed).unwrap();
        let verified =
            AccountStore::intent_fee_bill_evidence_sql(&tx, Some(scope), "cash-intent", 45)
                .unwrap();
        assert_eq!(verified.linked_bill_count, 1);
        assert_eq!(verified.conservative_verified_fee_usdt, Decimal::new(1, 2));
        assert_eq!(verified.fill, cost);
        assert_eq!(
            verified,
            AccountStore::intent_fee_bill_evidence_sql(&tx, Some(scope), "cash-intent", 45)
                .unwrap()
        );
        // Recorded fixture, not a production POST claim. Settlement must
        // reject a locally ACKed order whose central POST is not proven.
        AccountStore::record_order_readback_sql(
            &tx,
            Some(scope),
            "cash-intent",
            "order-1",
            IntentState::PartiallyFilled,
            Decimal::new(1, 1),
            42,
        )
        .unwrap();
        assert!(matches!(
            AccountStore::record_order_readback_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "order-1",
                IntentState::PartiallyFilled,
                Decimal::new(5, 2),
                43,
            ),
            Err(StoreError::Invalid("SPOT_ORDER_READBACK_FILL_REGRESSION"))
        ));
        assert!(matches!(
            AccountStore::bind_partial_entry_settlement_sql(
                &tx,
                Some(scope),
                "cash-intent",
                42,
                Decimal::new(1, 1),
                45,
            ),
            Err(StoreError::Invalid("SPOT_SETTLEMENT_RESERVATION_UNPROVEN"))
        ));
        tx.execute(
            "UPDATE risk_entries SET state='OPEN',post_authorized_at_ms=35,
             post_sequence=book_sequence+1,post_proof_digest=?1,post_source_digest=?2
             WHERE intent_id='cash-intent'",
            params!["a".repeat(64), "b".repeat(64)],
        )
        .unwrap();
        let settlement = AccountStore::bind_partial_entry_settlement_sql(
            &tx,
            Some(scope),
            "cash-intent",
            42,
            Decimal::new(1, 1),
            45,
        )
        .unwrap();
        assert_eq!(settlement.cumulative_entry_usd, Decimal::new(1001, 2));
        assert_eq!(settlement.venue_filled_quantity, Decimal::new(1, 1));
        assert_eq!(
            settlement,
            AccountStore::bind_partial_entry_settlement_sql(
                &tx,
                Some(scope),
                "cash-intent",
                42,
                Decimal::new(1, 1),
                45,
            )
            .unwrap()
        );
        // The recorded POST above staged a book sequence. A partial source
        // proof is not a central debit: acknowledge revision 1 while
        // the purchase is still partial, before terminal readback changes
        // its original receipt state. RiskBook and SQL ACK are atomic.
        tx.execute(
            "UPDATE risk_meta SET book_sequence=book_sequence+1 WHERE campaign_id='cash-campaign'",
            [],
        )
        .unwrap();
        let partial = AccountStore::partial_entry_settlement_receipt_sql(
            &tx,
            Some(scope.0),
            scope.1,
            "cash-intent",
        )
        .unwrap()
        .unwrap();
        assert_eq!(partial.settlement_revision, 1);
        assert!(
            AccountStore::partial_entry_ack_pending_sql(&tx, Some(scope), "cash-intent").unwrap()
        );
        let settle_partial = || {
            apply_original_unified_finance_transaction(
                &tx,
                scope.0,
                UnifiedFinanceWrite::SettleBoundEntry {
                    request: crate::account_worker::UnifiedFinanceBoundSettlement {
                        campaign: "cash-campaign".into(),
                        reservation_key: partial.reservation_key.clone(),
                        plan_sha256: partial.plan_hash.clone(),
                        expected_sequence: sequence(),
                        cumulative_entry_usd: partial.cumulative_entry_usd.normalize().to_string(),
                        settlement_revision: partial.settlement_revision,
                        source_digest: partial.source_digest.clone(),
                    },
                },
            )
            .unwrap()
        };
        // Simulate cancellation arriving before the original debit ACK.
        // This isolated branch must retain central exposure and recover
        // the same partial revision, not synthesize a replacement.
        tx.execute_batch("SAVEPOINT partial_ack_after_cancel")
            .unwrap();
        AccountStore::record_order_readback_sql(
            &tx,
            Some(scope),
            "cash-intent",
            "order-1",
            IntentState::Cancelled,
            Decimal::new(1, 1),
            44,
        )
        .unwrap();
        assert!(matches!(
            AccountStore::bind_terminal_entry_settlement_sql(
                &tx,
                Some(scope),
                "cash-intent",
                44,
                Decimal::new(1, 1),
                45,
            ),
            Err(StoreError::Invalid("SPOT_ENTRY_PARTIAL_ACK_PENDING"))
        ));
        assert!(matches!(
            settle_partial(),
            UnifiedFinanceWriteReceipt::BoundEntrySettled(_)
        ));
        assert!(
            !AccountStore::partial_entry_ack_pending_sql(&tx, Some(scope), "cash-intent").unwrap()
        );
        let retained: String = tx
            .query_row(
                "SELECT state FROM risk_receipts WHERE intent_id='cash-intent'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retained, "TERMINAL_PENDING_CENTRAL");
        tx.execute_batch("ROLLBACK TO partial_ack_after_cancel; RELEASE partial_ack_after_cancel")
            .unwrap();
        assert!(matches!(
            settle_partial(),
            UnifiedFinanceWriteReceipt::BoundEntrySettled(ref receipt)
                if receipt.cumulative_entry_usd == partial.cumulative_entry_usd.normalize().to_string()
        ));
        let partial_sequence = sequence();
        assert!(matches!(
            settle_partial(),
            UnifiedFinanceWriteReceipt::BoundEntrySettled(_)
        ));
        assert_eq!(sequence(), partial_sequence);
        assert!(
            !AccountStore::partial_entry_ack_pending_sql(&tx, Some(scope), "cash-intent").unwrap()
        );
        let fill = page.fills[0].clone();
        assert!(matches!(
            AccountStore::verified_spot_fill_bill_id_sql(
                &tx,
                Some(scope),
                &fill,
                Some("foreignclient")
            ),
            Err(StoreError::Invalid("SPOT_FILL_CLIENT_ID_CONFLICT"))
        ));
        let effect = AccountStore::pending_fill_effect_sql(&tx, Some(scope), &fill).unwrap();
        let (projected, _) =
            AccountStore::project_attributed_fill_sql(&tx, Some(scope), fill, effect, None)
                .unwrap();
        assert_eq!(projected.lots.len(), 1);
        assert_eq!(projected.lots[0].remaining_qty, Decimal::new(999, 4));
        assert_eq!(projected.lots[0].side, "long");
        assert!(projected.finance.is_empty());
        AccountStore::record_position_lots_sql(&tx, Some(scope), &projected.lots).unwrap();
        AccountStore::acknowledge_projected_fills_sql(
            &tx,
            Some(scope),
            &projected.projected_fill_ids,
        )
        .unwrap();
        let fill = page.fills[0].clone();
        let effect = AccountStore::pending_fill_effect_sql(&tx, Some(scope), &fill).unwrap();
        let (replay, _) =
            AccountStore::project_attributed_fill_sql(&tx, Some(scope), fill, effect, None)
                .unwrap();
        assert!(replay.lots.is_empty() && replay.finance.is_empty());

        // A canceled partial purchase retains the exact terminal quantity.
        let terminal = |order, filled, at| {
            AccountStore::record_order_readback_sql(
                &tx,
                Some(scope),
                "cash-intent",
                order,
                IntentState::Cancelled,
                filled,
                at,
            )
        };
        terminal("order-1", Decimal::new(1, 1), 46).unwrap();
        let saved = AccountStore::read_cash_spot_intent_sql(&tx, scope, "cash-request")
            .unwrap()
            .unwrap();
        terminal("order-1", Decimal::new(1, 1), 47).unwrap();
        for filled in [Decimal::ZERO, Decimal::new(2, 1)] {
            assert!(matches!(
                terminal("order-1", filled, 48),
                Err(StoreError::Invalid("SPOT_ORDER_READBACK_TERMINAL_CONFLICT"))
            ));
        }
        assert!(matches!(
            terminal("foreign-order", Decimal::new(1, 1), 48),
            Err(StoreError::Invalid("SPOT_ORDER_READBACK_IDENTITY_CONFLICT"))
        ));
        assert!(matches!(
            AccountStore::bind_terminal_entry_settlement_sql(
                &tx,
                Some(scope),
                "cash-intent",
                46,
                Decimal::ZERO,
                49,
            ),
            Err(StoreError::Invalid("SPOT_ZERO_ENTRY_ORDER_UNPROVEN"))
        ));
        let replay = AccountStore::read_cash_spot_intent_sql(&tx, scope, "cash-request")
            .unwrap()
            .unwrap();
        assert_eq!(replay.revision, saved.revision);
        assert_eq!(replay.state, IntentState::Cancelled);
        assert_eq!(
            tx.query_row::<String, _, _>(
                "SELECT filled_qty FROM orders WHERE order_id='order-1'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
            "0.1"
        );
        // Prepare a real typed local sale against the original projected
        // partial buy; retain the fixture savepoint, never contact a venue.
        let input = crate::finance::CashSpotSellInput {
            requested_base_debit: Decimal::new(999, 4),
            owned_base: Decimal::new(999, 4),
            available_base: Decimal::new(999, 4),
            peer_base_debit: Decimal::ZERO,
            lot_size: Decimal::new(1, 2),
            min_base: Decimal::new(1, 2),
            max_base: Decimal::ONE,
            fee_rate: Decimal::new(1, 3),
            fee_in_base: true,
        };
        let observed = |at| crate::CashSpotPlanSources {
            reference_generation: "reference".into(),
            fee_generation: "fee".into(),
            reference_received_at_ms: at,
            quote_received_at_ms: at,
            quote_exchange_at_ms: at,
            funds_received_at_ms: at,
            fee_received_at_ms: at,
            fee_exchange_at_ms: at,
            observed_at_ms: at,
        };
        let sale_decision = Decision {
            decision_id: "sale-decision".into(),
            decision_at: 50,
            ..decision.clone()
        };
        let mut sale = NewIntent {
            intent_id: "cash-sale".into(),
            idempotency_key: "cash-sale-request".into(),
            request_hash: "3".repeat(64),
            client_order_id: "cashsaleclient".into(),
            deadline: 100,
            plan_hash: String::new(),
            policy_revision: intent.policy_revision,
            risk_increase: false,
            instrument_id: intent.instrument_id.clone(),
            plan: crate::CashSpotSaleIntentPlan {
                original_intent_id: intent.intent_id.clone(),
                original_plan_hash: intent.plan_hash.clone(),
                order_type: CashSpotOrderType::Ioc,
                limit_price: Decimal::from(100),
                tick_size: Decimal::new(1, 1),
                quote: crate::finance::cash_spot_sell_quantity(&input).unwrap(),
                input: input.clone(),
                strategy_definition_version: "1".into(),
                strategy_parameters_digest: "params".into(),
                sources: observed(50),
            },
        };
        sale.plan_hash = sale.cash_sale_plan_hash(scope.0, scope.1).unwrap();
        let prepare_sale = |sale: &NewIntent<crate::CashSpotSaleIntentPlan>| {
            apply_original_unified_finance_transaction(
                &tx,
                scope.0,
                UnifiedFinanceWrite::PrepareCashSpotSale {
                    account: scope.1.into(),
                    decision: sale_decision.clone(),
                    intent: Box::new(sale.clone()),
                },
            )
        };
        assert!(matches!(
            prepare_sale(&sale).unwrap(),
            UnifiedFinanceWriteReceipt::Prepared { inserted: true, .. }
        ));
        assert!(matches!(
            prepare_sale(&sale).unwrap(),
            UnifiedFinanceWriteReceipt::Prepared {
                inserted: false,
                ..
            }
        ));
        let saved =
            AccountStore::find_product_intent_sql(&tx, Some(scope), "intent_id", "cash-sale")
                .unwrap()
                .unwrap();
        assert!(matches!(
            saved,
            crate::TradeIntentReadback::CashSpotSale(saved)
                if saved.plan == sale.plan && saved.state == IntentState::Prepared
        ));
        let mut conflict = sale.clone();
        conflict.request_hash = "4".repeat(64);
        conflict.plan_hash = conflict.cash_sale_plan_hash(scope.0, scope.1).unwrap();
        assert!(matches!(
            prepare_sale(&conflict),
            Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT"))
        ));
        // A protective claim and manual local sale share the same writer.
        // No real stop POST is performed by this recorded fixture.
        tx.execute_batch("SAVEPOINT cash_stop_claim").unwrap();
        let stop_limits = crate::finance::CashSpotStopLimits {
            max_stop_usdt: Decimal::from(100),
            max_market_usdt: Decimal::from(100),
            max_market_usd: Decimal::from(100),
            observed_base_usdt: Decimal::from(100),
            observed_base_usd: Decimal::from(101),
            tick_size: Decimal::new(1, 1),
        };
        let stop = |current: &crate::finance::CashSpotSellInput| {
            AccountStore::claim_cash_spot_stop_sql(
                &tx,
                scope,
                "cash-intent",
                1,
                current,
                &stop_limits,
                &observed(51),
                51,
            )
        };
        assert!(matches!(
            stop(&input),
            Err(StoreError::Invalid("SPOT_STOP_ENTRY_SETTLEMENT_PENDING"))
        ));
        let mut fills_cursor = capture.cursor.clone();
        fills_cursor.watermark = 49;
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &fills_cursor).unwrap();
        let mut bills_cursor = bill_page.cursor.clone();
        bills_cursor.watermark = 49;
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &bills_cursor).unwrap();
        AccountStore::bind_terminal_entry_settlement_sql(
            &tx,
            Some(scope),
            "cash-intent",
            46,
            Decimal::new(1, 1),
            49,
        )
        .unwrap();
        let mut forged = input.clone();
        forged.owned_base = Decimal::ONE;
        assert!(stop(&forged).is_err());
        let check_limit = |limits: &crate::finance::CashSpotStopLimits| {
            AccountStore::claim_cash_spot_stop_sql(
                &tx,
                scope,
                "cash-intent",
                1,
                &input,
                limits,
                &observed(51),
                51,
            )
        };
        for (limits, expected) in [
            (
                crate::finance::CashSpotStopLimits {
                    max_stop_usdt: Decimal::ONE,
                    ..stop_limits.clone()
                },
                "SPOT_STOP_MAX_STOP_USDT_EXCEEDED",
            ),
            (
                crate::finance::CashSpotStopLimits {
                    max_market_usdt: Decimal::ONE,
                    ..stop_limits.clone()
                },
                "SPOT_STOP_MAX_MARKET_USDT_EXCEEDED",
            ),
            (
                crate::finance::CashSpotStopLimits {
                    max_market_usd: Decimal::ONE,
                    ..stop_limits.clone()
                },
                "SPOT_STOP_MAX_MARKET_USD_EXCEEDED",
            ),
            (
                crate::finance::CashSpotStopLimits {
                    max_stop_usdt: Decimal::ZERO,
                    ..stop_limits.clone()
                },
                "SPOT_STOP_MARKET_LIMIT_SOURCE_INVALID",
            ),
        ] {
            assert!(
                matches!(check_limit(&limits), Err(StoreError::Invalid(code)) if code == expected)
            );
        }
        let claim = stop(&input).unwrap().unwrap();
        assert_eq!(claim.original_intent_id, "cash-intent");
        assert_eq!(claim.client_order_id.len(), 32);
        assert_eq!(claim.quote, sale.plan.quote);
        assert_eq!(claim.trigger_price, intent.plan.stop_price);
        assert!(stop(&input).unwrap().is_none());
        assert_eq!(
            AccountStore::cash_spot_stop_claim_sql(&tx, scope, "cash-intent").unwrap(),
            Some(claim.clone())
        );
        let mut protection = crate::ProtectionReceipt {
            intent_id: "cash-intent".into(),
            algo_id: "123".into(),
            side: "sell".into(),
            quantity: claim.quote.order_base,
            trigger_price: claim.trigger_price,
            trigger_basis: "last".into(),
            verified_at: 52,
            source_digest: "a".repeat(64),
        };
        let verify_stop =
            |p: &crate::ProtectionReceipt| AccountStore::verify_protection_sql(&tx, Some(scope), p);
        let mut bad = protection.clone();
        bad.quantity += input.lot_size;
        assert!(verify_stop(&bad).is_err());
        bad = protection.clone();
        bad.trigger_basis = "mark".into();
        assert!(verify_stop(&bad).is_err());
        assert!(
            AccountStore::protection_sql(&tx, Some(scope), "cash-intent")
                .unwrap()
                .is_none()
        );
        let buy_receipt = AccountStore::reservation_receipt_sql(
            &tx,
            Some(scope),
            "cash-intent",
            crate::CentralReceiptView::Retained,
        )
        .unwrap()
        .unwrap();
        let recover_cash = || {
            AccountStore::recovery_cash_protections_sql(
                &tx,
                scope,
                std::slice::from_ref(&buy_receipt),
            )
        };
        assert!(matches!(
            recover_cash(),
            Err(StoreError::Invalid("STORAGE_RECOVERY_CASH_STOP_MISSING"))
        ));
        verify_stop(&protection).unwrap();
        verify_stop(&protection).unwrap();
        let restored = recover_cash().unwrap();
        assert_eq!(restored.len(), 1);
        // A live stop is insufficient until the original terminal entry
        // debit is acknowledged by the same financial owner.
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 52, None).is_err());
        tx.execute_batch("SAVEPOINT protected_cash_census").unwrap();
        let live_entry = AccountStore::final_entry_settlement_receipt_sql(
            &tx,
            scope.0,
            scope.1,
            "cash-intent",
            false,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(
            apply_original_unified_finance_transaction(
                &tx,
                scope.0,
                UnifiedFinanceWrite::SettleBoundEntry {
                    request: crate::account_worker::UnifiedFinanceBoundSettlement {
                        campaign: "cash-campaign".into(),
                        reservation_key: live_entry.reservation_key.clone(),
                        plan_sha256: live_entry.plan_hash.clone(),
                        expected_sequence: sequence(),
                        cumulative_entry_usd: live_entry
                            .cumulative_entry_usd
                            .normalize()
                            .to_string(),
                        settlement_revision: live_entry.settlement_revision,
                        source_digest: live_entry.source_digest.clone(),
                    },
                },
            )
            .unwrap(),
            UnifiedFinanceWriteReceipt::BoundEntrySettled(_)
        ));
        let (_, live, _) = AccountStore::census_intents_sql(&tx, scope, 16, 52, None).unwrap();
        assert_eq!(
            live.iter()
                .filter(|entry| entry.live_exposure.is_some())
                .count(),
            1
        );
        let buy = live
            .iter()
            .find(|entry| entry.intent.intent_id == "cash-intent")
            .unwrap();
        let evidence = buy.live_exposure.as_ref().unwrap();
        assert_eq!(evidence.settlement, live_entry);
        assert_eq!(evidence.claim, claim);
        assert_eq!(evidence.protection.algo_id, protection.algo_id);
        assert!(buy.terminal_release.is_none());
        // The same protected receipt is not a flat terminal-release grant.
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 52, Some("cash-intent")).is_err());
        tx.execute_batch("SAVEPOINT protected_cash_orphan").unwrap();
        tx.execute(
            "UPDATE position_lots SET intent_id='cash-peer' WHERE intent_id='cash-intent'",
            [],
        )
        .unwrap();
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 52, None).is_err());
        tx.execute_batch("ROLLBACK TO protected_cash_orphan; RELEASE protected_cash_orphan")
            .unwrap();
        tx.execute(
            "UPDATE position_lots SET remaining_qty='0.05' WHERE intent_id='cash-intent'",
            [],
        )
        .unwrap();
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 52, None).is_err());
        tx.execute_batch("ROLLBACK TO protected_cash_census; RELEASE protected_cash_census")
            .unwrap();
        assert_eq!(restored[0].0, claim);
        assert_eq!(restored[0].1.algo_id, protection.algo_id);
        assert!(matches!(
            AccountStore::recovery_cash_protections_sql(&tx, scope, &[]),
            Err(StoreError::Invalid(
                "STORAGE_RECOVERY_CASH_LOT_UNATTRIBUTED"
            ))
        ));
        tx.execute_batch("SAVEPOINT recovery_lot_changed").unwrap();
        tx.execute(
            "UPDATE position_lots SET remaining_qty='0.05' WHERE intent_id='cash-intent'",
            [],
        )
        .unwrap();
        assert!(recover_cash().is_err());
        tx.execute_batch("ROLLBACK TO recovery_lot_changed; RELEASE recovery_lot_changed")
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&recover_cash().unwrap()).unwrap(),
            serde_json::to_vec(&restored).unwrap()
        );
        bad = protection.clone();
        bad.algo_id = "456".into();
        assert!(verify_stop(&bad).is_err());
        protection.verified_at = 53;
        verify_stop(&protection).unwrap();
        assert_ne!(
            serde_json::to_vec(&recover_cash().unwrap()).unwrap(),
            serde_json::to_vec(&restored).unwrap()
        );
        assert_eq!(
            AccountStore::protection_sql(&tx, Some(scope), "cash-intent")
                .unwrap()
                .unwrap()
                .algo_id,
            "123"
        );
        let trigger = crate::finance::CashSpotStopTrigger {
            original_intent_id: claim.original_intent_id.clone(),
            original_plan_hash: claim.original_plan_hash.clone(),
            instrument_id: claim.instrument_id.clone(),
            stop_client_id: claim.client_order_id.clone(),
            algo_id: "123".into(),
            order_id: "456".into(),
            order_client_id: "stopchild456".into(),
            order_base: claim.quote.order_base,
            triggered_at_ms: 54,
            order_created_at_ms: 55,
            source_digest: "b".repeat(64),
        };
        let bind = |t: &crate::finance::CashSpotStopTrigger| {
            AccountStore::bind_cash_spot_stop_triggers_sql(&tx, scope, std::slice::from_ref(t), 56)
                .map(|mut bound| bound.remove(0))
        };
        tx.execute_batch("SAVEPOINT stop_no_child").unwrap();
        let canceled = crate::finance::CashSpotStopNoChild {
            original_intent_id: claim.original_intent_id.clone(),
            original_plan_hash: claim.original_plan_hash.clone(),
            instrument_id: claim.instrument_id.clone(),
            stop_client_id: claim.client_order_id.clone(),
            algo_id: "123".into(),
            state: "canceled".into(),
            failure_code: String::new(),
            venue_updated_at_ms: 54,
            inventory_read_at_ms: 55,
            source_digest: "d".repeat(64),
        };
        let record = |proof: &crate::finance::CashSpotStopNoChild| {
            AccountStore::record_cash_stop_no_child_sql(&tx, scope, proof, 56)
        };
        let mut bad = canceled.clone();
        bad.algo_id = "124".into();
        assert!(record(&bad).is_err());
        bad = canceled.clone();
        bad.state = "partially_failed".into();
        assert!(record(&bad).is_err());
        assert_eq!(record(&canceled).unwrap(), canceled);
        assert_eq!(record(&canceled).unwrap(), canceled);
        assert!(bind(&trigger).is_err());
        assert!(verify_stop(&protection).is_err());
        assert!(stop(&input).unwrap().is_none());
        assert!(
            !AccountStore::cash_stop_terminal_released_sql(&tx, scope, "cash-intent", 56).unwrap()
        );
        assert!(
            !AccountStore::cash_stop_terminal_released_sql(&tx, scope, "cash-intent", 57).unwrap()
        );
        let mut covered_fills = fills_cursor.clone();
        covered_fills.watermark = 55;
        let mut covered_bills = bills_cursor.clone();
        covered_bills.watermark = 55;
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &covered_fills).unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &covered_bills).unwrap();
        assert!(
            AccountStore::cash_stop_terminal_released_sql(&tx, scope, "cash-intent", 57).unwrap()
        );
        assert_eq!(
            AccountStore::verify_cash_owned_inventory_sql(
                &tx,
                scope,
                &claim.instrument_id,
                &claim.original_intent_id,
                &claim.original_plan_hash,
            )
            .unwrap(),
            input.owned_base
        );
        // A successor is impossible before the previous independent
        // terminal proof, source coverage and newer balance all agree.
        let rearm = |attempt, at| {
            AccountStore::claim_cash_spot_stop_sql(
                &tx,
                scope,
                "cash-intent",
                attempt,
                &input,
                &stop_limits,
                &observed(at),
                at,
            )
        };
        assert!(rearm(3, 58).is_err());
        assert!(rearm(2, 56).is_err());
        tx.execute_batch("SAVEPOINT rearm_close_request").unwrap();
        let close_request = |hash: &str, body: &str, expiry, at| {
            AccountStore::bind_cash_close_request_sql(
                &tx,
                scope,
                "cash-intent",
                hash,
                body,
                expiry,
                at,
            )
        };
        let key = "a".repeat(64);
        let body = "b".repeat(64);
        assert_eq!(close_request(&key, &body, 60, 58).unwrap(), 60);
        assert_eq!(close_request(&key, &body, 90, 59).unwrap(), 60);
        assert!(close_request(&key, &"c".repeat(64), 90, 59).is_err());
        assert!(close_request(&"d".repeat(64), &body, 90, 59).is_err());
        assert!(matches!(
            rearm(2, 59),
            Err(StoreError::Invalid("SPOT_CLOSE_REQUEST_PENDING"))
        ));
        assert!(close_request(&key, &body, 90, 60).is_err());
        assert!(rearm(2, 60).unwrap().is_some());
        tx.execute_batch("ROLLBACK TO rearm_close_request; RELEASE rearm_close_request")
            .unwrap();
        tx.execute_batch("SAVEPOINT rearm_peer_sale").unwrap();
        AccountStore::reserve_cash_spot_sale_sql(
            &tx,
            scope,
            &sale.intent_id,
            &input,
            &observed(58),
            58,
        )
        .unwrap();
        assert!(matches!(
            rearm(2, 59),
            Err(StoreError::Invalid("SPOT_SALE_PEER_BASE_UNRESOLVED"))
        ));
        tx.execute_batch("ROLLBACK TO rearm_peer_sale; RELEASE rearm_peer_sale")
            .unwrap();
        let next = rearm(2, 58).unwrap().unwrap();
        assert_eq!(next.attempt, 2);
        assert_ne!(next.client_order_id, claim.client_order_id);
        assert!(rearm(2, 58).unwrap().is_none());
        assert_eq!(record(&canceled).unwrap(), canceled);
        assert!(bind(&trigger).is_err());
        assert!(
            !AccountStore::cash_stop_terminal_released_sql(&tx, scope, "cash-intent", 59).unwrap()
        );
        assert!(
            AccountStore::protection_sql(&tx, Some(scope), "cash-intent")
                .unwrap()
                .is_none()
        );
        let mut next_protection = protection.clone();
        next_protection.verified_at = 59;
        assert!(verify_stop(&next_protection).is_err());
        next_protection.algo_id = "789".into();
        verify_stop(&next_protection).unwrap();
        tx.execute_batch("ROLLBACK TO stop_no_child; RELEASE stop_no_child")
            .unwrap();
        let mut foreign = trigger.clone();
        foreign.algo_id = "124".into();
        assert!(bind(&foreign).is_err());
        foreign = trigger.clone();
        foreign.order_base += input.lot_size;
        assert!(bind(&foreign).is_err());
        let trigger = crate::finance::CashSpotStopTrigger {
            order_base: Decimal::new(5, 2),
            ..trigger
        };
        let other_child = crate::finance::CashSpotStopTrigger {
            order_id: "457".into(),
            order_client_id: "stopchild457".into(),
            order_base: claim.quote.order_base - trigger.order_base,
            ..trigger.clone()
        };
        let children = vec![trigger.clone(), other_child.clone()];
        let bind_group = |items: &[crate::finance::CashSpotStopTrigger]| {
            AccountStore::bind_cash_spot_stop_triggers_sql(&tx, scope, items, 56)
        };
        let mut excessive = other_child.clone();
        excessive.order_base += input.lot_size;
        assert!(bind_group(&[trigger.clone(), excessive]).is_err());
        assert!(bind_group(&[trigger.clone(), trigger.clone()]).is_err());
        let mut triggered_capture = capture.clone();
        triggered_capture.cursor.watermark = 60;
        triggered_capture.rows[0].client_order_id = trigger.order_client_id.clone();
        triggered_capture.rows[0].bill_id = "stop-sale-bill".into();
        triggered_capture.rows[0].sub_type = "2".into();
        triggered_capture.rows[0].fill = crate::Fill {
            fill_id: "BTC-USDT:trade-stop:456".into(),
            trade_id: "trade-stop".into(),
            exchange_order_id: "456".into(),
            side: "sell".into(),
            qty: Decimal::new(4, 2),
            price: Decimal::from(70),
            fee: Decimal::new(-4, 5),
            time: 55,
            ..capture.rows[0].fill.clone()
        };
        assert!(matches!(
            AccountStore::bind_captured_fills_sql(&tx, Some(scope), &triggered_capture),
            Err(StoreError::Invalid("SPOT_STOP_SOURCE_BINDING_PENDING"))
        ));
        assert_eq!(
            bind_group(&[other_child.clone(), trigger.clone()]).unwrap(),
            children
        );
        assert!(recover_cash().is_err());
        foreign = trigger.clone();
        foreign.source_digest = "c".repeat(64);
        assert_eq!(
            bind_group(&[foreign.clone(), other_child.clone()]).unwrap(),
            children
        );
        assert!(bind(&trigger).is_err());
        for child in &children {
            let (bound, parent) = AccountStore::cash_stop_source_owner_sql(
                &tx,
                scope,
                &child.instrument_id,
                &child.order_client_id,
                &child.order_id,
                child.order_created_at_ms,
            )
            .unwrap()
            .unwrap();
            assert_eq!(&bound, child);
            assert_eq!(parent, claim);
            assert!(
                AccountStore::cash_stop_source_owner_sql(
                    &tx,
                    scope,
                    &child.instrument_id,
                    &child.order_client_id,
                    "foreign-order",
                    child.order_created_at_ms,
                )
                .is_err()
            );
        }
        foreign.order_id = "458".into();
        assert!(bind_group(&[foreign, other_child.clone()]).is_err());
        assert!(matches!(
            verify_stop(&protection),
            Err(StoreError::Invalid("SPOT_STOP_ALREADY_TRIGGERED"))
        ));
        assert!(stop(&input).unwrap().is_none());
        let trigger_page =
            AccountStore::bind_captured_fills_sql(&tx, Some(scope), &triggered_capture).unwrap();
        assert!(trigger_page.fills[0].intent_id.is_none());
        AccountStore::record_source_fills_sql(&tx, Some(scope), &trigger_page.fills).unwrap();
        AccountStore::record_spot_fill_sources_sql(&tx, scope.0, scope.1, &triggered_capture, 60)
            .unwrap();
        let f = trigger_page.fills[0].clone();
        let effect = AccountStore::pending_fill_effect_sql(&tx, Some(scope), &f).unwrap();
        let (projected, _) =
            AccountStore::project_attributed_fill_sql(&tx, Some(scope), f.clone(), effect, None)
                .unwrap();
        assert_eq!(projected.lots.len(), 1);
        assert_eq!(projected.lots[0].intent_id.as_deref(), Some("cash-intent"));
        assert_eq!(projected.lots[0].remaining_qty, Decimal::new(5986, 5));
        AccountStore::record_position_lots_sql(&tx, Some(scope), &projected.lots).unwrap();
        AccountStore::acknowledge_projected_fills_sql(
            &tx,
            Some(scope),
            &projected.projected_fill_ids,
        )
        .unwrap();
        let effect = AccountStore::pending_fill_effect_sql(&tx, Some(scope), &f).unwrap();
        assert!(
            AccountStore::project_attributed_fill_sql(&tx, Some(scope), f, effect, None)
                .unwrap()
                .0
                .lots
                .is_empty()
        );
        AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &trigger_page).unwrap();
        let mut stop_bill = bill_page.clone();
        stop_bill.rows[0].bill_id = "stop-sale-bill".into();
        stop_bill.rows[0].client_order_id = trigger.order_client_id.clone();
        stop_bill.rows[0].order_id = trigger.order_id.clone();
        stop_bill.rows[0].trade_id = "trade-stop".into();
        stop_bill.rows[0].bill_sub_type = "2".into();
        stop_bill.rows[0].fee = Some(Decimal::new(-4, 5));
        stop_bill.rows[0].balance_change = Some(Decimal::new(-4004, 5));
        stop_bill.rows[0].time = 56;
        stop_bill.cursor.watermark = 60;
        let terminal_stop = crate::finance::CashSpotStopTerminal {
            binding: trigger.clone(),
            state: IntentState::Cancelled,
            filled_base: Decimal::new(4, 2),
            venue_updated_at_ms: 56,
        };
        let other_terminal = crate::finance::CashSpotStopTerminal {
            binding: other_child,
            state: IntentState::Cancelled,
            filled_base: Decimal::ZERO,
            venue_updated_at_ms: 57,
        };
        let terminals = vec![terminal_stop.clone(), other_terminal.clone()];
        let settle = || AccountStore::settle_cash_stop_sql(&tx, scope, &terminals, 61);
        assert!(settle().is_err());
        let billed = AccountStore::bind_captured_bills_sql(&tx, Some(scope), &stop_bill).unwrap();
        AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &billed).unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &triggered_capture.cursor)
            .unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &stop_bill.cursor).unwrap();
        assert!(
            AccountStore::settle_cash_stop_sql(
                &tx,
                scope,
                std::slice::from_ref(&terminal_stop),
                61,
            )
            .is_err()
        );
        let settlement = settle().unwrap();
        assert_eq!(settlement.terminals, terminals);
        assert_eq!(settlement.base_debit, Decimal::new(4004, 5));
        assert_eq!(settlement.net_quote_credit, Decimal::new(28, 1));
        assert_eq!(settlement.remaining_base, Decimal::new(5986, 5));
        assert_eq!(settle().unwrap(), settlement);
        assert!(
            !AccountStore::cash_stop_terminal_released_sql(&tx, scope, "cash-intent", 61).unwrap()
        );
        assert!(
            AccountStore::cash_stop_terminal_released_sql(&tx, scope, "cash-intent", 62).unwrap()
        );
        // Preserve the old execution when protection is rearmed for the residual.
        tx.execute_batch("SAVEPOINT partial_stop_rearm").unwrap();
        let residual = crate::finance::CashSpotSellInput {
            requested_base_debit: settlement.remaining_base,
            owned_base: settlement.remaining_base,
            available_base: settlement.remaining_base,
            ..input.clone()
        };
        let rearm_residual = |current: &crate::finance::CashSpotSellInput| {
            AccountStore::claim_cash_spot_stop_sql(
                &tx,
                scope,
                "cash-intent",
                2,
                current,
                &stop_limits,
                &observed(62),
                62,
            )
        };
        assert!(rearm_residual(&input).is_err());
        let next = rearm_residual(&residual).unwrap().unwrap();
        assert_eq!(next.input.owned_base, settlement.remaining_base);
        assert!(next.quote.order_base < claim.quote.order_base);
        assert_ne!(next.client_order_id, claim.client_order_id);
        assert_eq!(settle().unwrap(), settlement);
        assert_eq!(
            AccountStore::cash_stop_source_owner_sql(
                &tx,
                scope,
                &trigger.instrument_id,
                &trigger.order_client_id,
                &trigger.order_id,
                terminal_stop.venue_updated_at_ms,
            )
            .unwrap(),
            Some((trigger.clone(), claim.clone()))
        );
        assert!(
            !AccountStore::cash_stop_terminal_released_sql(&tx, scope, "cash-intent", 63).unwrap()
        );
        tx.execute_batch("ROLLBACK TO partial_stop_rearm; RELEASE partial_stop_rearm")
            .unwrap();
        let entry = AccountStore::final_entry_settlement_receipt_sql(
            &tx,
            scope.0,
            scope.1,
            "cash-intent",
            false,
        )
        .unwrap()
        .unwrap();
        assert!(
            AccountStore::cash_spot_flat_close_sql(&tx, scope, "cash-intent", &entry, 62,).is_err()
        );
        // Even a corrupted/missing lot is not evidence that the actual
        // acquired BASE was fully sold.
        tx.execute_batch("SAVEPOINT false_flat").unwrap();
        tx.execute(
            "UPDATE position_lots SET remaining_qty='0' WHERE intent_id='cash-intent'",
            [],
        )
        .unwrap();
        assert!(
            AccountStore::cash_spot_flat_close_sql(&tx, scope, "cash-intent", &entry, 62,).is_err()
        );
        tx.execute_batch("ROLLBACK TO false_flat; RELEASE false_flat")
            .unwrap();
        let mut conflicting = terminal_stop.clone();
        conflicting.filled_base = Decimal::new(5, 2);
        assert!(
            AccountStore::settle_cash_stop_sql(&tx, scope, &[conflicting, other_terminal], 62)
                .is_err()
        );
        // A later conflicting bill invalidates the release proof.
        tx.execute_batch("SAVEPOINT stop_late_bill").unwrap();
        let mut late = stop_bill.clone();
        late.rows[0].bill_id = "stop-sale-extra".into();
        late.rows[0].time = 62;
        late.cursor.watermark = 63;
        let billed = AccountStore::bind_captured_bills_sql(&tx, Some(scope), &late).unwrap();
        AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &billed).unwrap();
        assert!(
            AccountStore::cash_stop_terminal_released_sql(&tx, scope, "cash-intent", 64).is_err()
        );
        tx.execute_batch("ROLLBACK TO stop_late_bill; RELEASE stop_late_bill")
            .unwrap();
        // The outstanding claim still excludes a sale with a stale balance.
        assert!(matches!(
            AccountStore::reserve_cash_spot_sale_sql(
                &tx,
                scope,
                &sale.intent_id,
                &input,
                &observed(52),
                52,
            ),
            Err(StoreError::Invalid("SPOT_SALE_PROTECTION_UNRECONCILED"))
        ));
        tx.execute_batch("ROLLBACK TO cash_stop_claim; RELEASE cash_stop_claim")
            .unwrap();

        // Exact full native close (no simulated fee, no dust) in a separate
        // savepoint; the original acquire and independent sell bill persist.
        tx.execute_batch("SAVEPOINT full_cash_stop").unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &fills_cursor).unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &bills_cursor).unwrap();
        let entry = AccountStore::bind_terminal_entry_settlement_sql(
            &tx,
            Some(scope),
            "cash-intent",
            46,
            Decimal::new(1, 1),
            49,
        )
        .unwrap();
        let full_input = crate::finance::CashSpotSellInput {
            lot_size: Decimal::new(1, 4),
            min_base: Decimal::new(1, 4),
            fee_rate: Decimal::ZERO,
            ..input.clone()
        };
        let full = stop(&full_input).unwrap().unwrap();
        let full_protection = crate::ProtectionReceipt {
            quantity: full.quote.order_base,
            verified_at: 52,
            ..protection.clone()
        };
        verify_stop(&full_protection).unwrap();
        // Exercise the same joint central accounting operation as the zero
        // fill case, now with actual consumed entry capital retained.
        assert_eq!(entry.settlement_revision, partial.settlement_revision + 1);
        assert_eq!(entry.cumulative_entry_usd, partial.cumulative_entry_usd);
        assert_ne!(entry.source_digest, partial.source_digest);
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 52, None).is_err());
        let settled = apply_original_unified_finance_transaction(
            &tx,
            scope.0,
            UnifiedFinanceWrite::SettleBoundEntry {
                request: crate::account_worker::UnifiedFinanceBoundSettlement {
                    campaign: "cash-campaign".into(),
                    reservation_key: entry.reservation_key.clone(),
                    plan_sha256: entry.plan_hash.clone(),
                    expected_sequence: sequence(),
                    cumulative_entry_usd: entry.cumulative_entry_usd.normalize().to_string(),
                    settlement_revision: entry.settlement_revision,
                    source_digest: entry.source_digest.clone(),
                },
            },
        )
        .unwrap();
        assert!(matches!(
            settled,
            UnifiedFinanceWriteReceipt::BoundEntrySettled(_)
        ));
        // One continuous lifecycle: central entry debit and the verified
        // live stop must be retained through the subsequent reducing fill.
        let (_, active, _) = AccountStore::census_intents_sql(&tx, scope, 16, 52, None).unwrap();
        let owned = active
            .iter()
            .find(|cash| cash.intent.intent_id == "cash-intent")
            .unwrap()
            .live_exposure
            .as_ref()
            .unwrap();
        assert_eq!(owned.claim, full);
        assert_eq!(owned.settlement, entry);
        assert_eq!(owned.protection.algo_id, full_protection.algo_id);
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 52, Some("cash-intent")).is_err());
        let full_trigger = crate::finance::CashSpotStopTrigger {
            order_base: full.quote.order_base,
            ..trigger.clone()
        };
        bind(&full_trigger).unwrap();
        // Neither the old live receipt nor the trigger identity alone
        // authorizes new risk or a premature terminal release.
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 56, None).is_err());
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 56, Some("cash-intent")).is_err());
        let mut full_capture = triggered_capture.clone();
        full_capture.rows[0].fill.qty = full.quote.order_base;
        full_capture.rows[0].fill.fee = Decimal::ZERO;
        let captured =
            AccountStore::bind_captured_fills_sql(&tx, Some(scope), &full_capture).unwrap();
        AccountStore::record_source_fills_sql(&tx, Some(scope), &captured.fills).unwrap();
        AccountStore::record_spot_fill_sources_sql(&tx, scope.0, scope.1, &full_capture, 60)
            .unwrap();
        let f = captured.fills[0].clone();
        let effect = AccountStore::pending_fill_effect_sql(&tx, Some(scope), &f).unwrap();
        let (projected, _) =
            AccountStore::project_attributed_fill_sql(&tx, Some(scope), f, effect, None).unwrap();
        assert_eq!(projected.lots[0].remaining_qty, Decimal::ZERO);
        AccountStore::record_position_lots_sql(&tx, Some(scope), &projected.lots).unwrap();
        AccountStore::acknowledge_projected_fills_sql(
            &tx,
            Some(scope),
            &projected.projected_fill_ids,
        )
        .unwrap();
        AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &captured).unwrap();
        let mut full_bill = stop_bill.clone();
        full_bill.rows[0].fee = Some(Decimal::ZERO);
        full_bill.rows[0].balance_change = Some(-full.quote.order_base);
        let billed = AccountStore::bind_captured_bills_sql(&tx, Some(scope), &full_bill).unwrap();
        AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &billed).unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &full_capture.cursor).unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &full_bill.cursor).unwrap();
        let terminal = crate::finance::CashSpotStopTerminal {
            binding: full_trigger,
            state: IntentState::Filled,
            filled_base: full.quote.order_base,
            venue_updated_at_ms: 56,
        };
        assert_eq!(
            AccountStore::settle_cash_stop_sql(&tx, scope, std::slice::from_ref(&terminal), 61)
                .unwrap()
                .remaining_base,
            Decimal::ZERO
        );
        assert!(
            AccountStore::cash_spot_flat_close_sql(&tx, scope, "cash-intent", &entry, 61).is_err()
        );
        let flat =
            AccountStore::cash_spot_flat_close_sql(&tx, scope, "cash-intent", &entry, 62).unwrap();
        assert_eq!(flat.len(), 64);
        assert_eq!(
            AccountStore::cash_spot_flat_close_sql(&tx, scope, "cash-intent", &entry, 63).unwrap(),
            flat
        );
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 62, None).is_err());
        assert!(AccountStore::census_intents_sql(&tx, scope, 16, 62, Some("cash-peer")).is_err());
        let (_, cash, _) =
            AccountStore::census_intents_sql(&tx, scope, 16, 62, Some("cash-intent")).unwrap();
        assert_eq!(cash[0].terminal_release.as_ref(), Some(&entry));
        assert_eq!(cash[0].flat_close_digest.as_deref(), Some(flat.as_str()));
        let positive_release = crate::risk::TerminalResolveInput {
            account: account.clone(),
            intent: "cash-intent".into(),
            reservation: entry.reservation_key.clone(),
            plan_sha256: entry.plan_hash.clone(),
            generation: 7,
            expected_sequence: sequence(),
            now_ms: 64,
            census: crate::risk::VerifiedCensus {
                generated_at_ms: 63,
                read_floor_ms: 62,
                ..census.clone()
            },
        };
        let resolve_positive = || {
            apply_original_unified_finance_transaction(
                &tx,
                scope.0,
                UnifiedFinanceWrite::ResolveTerminal {
                    campaign: "cash-campaign".into(),
                    input: positive_release.clone(),
                },
            )
            .unwrap()
        };
        assert!(matches!(
            resolve_positive(),
            UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::TerminalReleased {
                replayed: false,
                ..
            })
        ));
        let released_sequence = sequence();
        assert!(matches!(
            resolve_positive(),
            UnifiedFinanceWriteReceipt::Risk(crate::risk::UnifiedRiskDecision::TerminalReleased {
                replayed: true,
                ..
            })
        ));
        assert_eq!(sequence(), released_sequence);
        let totals: (String, String, String, String) = tx.query_row(
            "SELECT global_reserved_usdt,loss_reserved_usd,entry_reserved_usd,entry_consumed_usd
             FROM risk_meta WHERE campaign_id='cash-campaign'",
            [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).unwrap();
        assert_eq!(
            totals,
            (
                "0".into(),
                "0".into(),
                "0".into(),
                entry.cumulative_entry_usd.normalize().to_string()
            )
        );
        tx.execute_batch("ROLLBACK TO full_cash_stop; RELEASE full_cash_stop")
            .unwrap();

        let held = AccountStore::reserve_cash_spot_sale_sql(
            &tx,
            scope,
            &sale.intent_id,
            &input,
            &observed(51),
            51,
        )
        .unwrap();
        tx.execute_batch("SAVEPOINT cash_stop_peer_sale").unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &fills_cursor).unwrap();
        AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &bills_cursor).unwrap();
        AccountStore::bind_terminal_entry_settlement_sql(
            &tx,
            Some(scope),
            "cash-intent",
            46,
            Decimal::new(1, 1),
            49,
        )
        .unwrap();
        assert!(matches!(
            stop(&input),
            Err(StoreError::Invalid("SPOT_SALE_PEER_BASE_UNRESOLVED"))
        ));
        tx.execute_batch("ROLLBACK TO cash_stop_peer_sale; RELEASE cash_stop_peer_sale")
            .unwrap();
        assert_eq!(held.reservation_key, "local:cash-sale");
        // Cancel before BEGIN_POST, including a repeated release after restart.
        // Reuse the exact original rejection and local no-send acknowledgement.
        tx.execute_batch("SAVEPOINT sale_unsent").unwrap();
        assert!(
            AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                &sale.intent_id,
                "USER_CANCELLED_UNSENT",
                52,
                false,
            )
            .unwrap()
        );
        for _ in 0..2 {
            AccountStore::acknowledge_local_unsent_release_sql(
                &tx,
                Some(scope),
                &sale.intent_id,
                scope.1,
                53,
            )
            .unwrap();
        }
        assert_eq!(
            tx.query_row::<String, _, _>(
                "SELECT state FROM risk_receipts WHERE intent_id='cash-sale'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
            "RELEASED"
        );
        assert!(
            !AccountStore::claim_cash_spot_sale_sql(
                &tx,
                scope,
                &sale.intent_id,
                &sale.plan_hash,
                sale.policy_revision,
                &input,
                &observed(52),
                53,
            )
            .unwrap()
        );
        tx.execute_batch("ROLLBACK TO sale_unsent; RELEASE sale_unsent")
            .unwrap();
        let claim = |sources: &crate::CashSpotPlanSources,
                     current: &crate::finance::CashSpotSellInput| {
            AccountStore::claim_cash_spot_sale_sql(
                &tx,
                scope,
                &sale.intent_id,
                &sale.plan_hash,
                sale.policy_revision,
                current,
                sources,
                53,
            )
        };
        assert!(matches!(
            claim(&observed(51), &input),
            Err(StoreError::Invalid("SPOT_SALE_POST_HELD_SOURCE_UNPROVEN"))
        ));
        let mut insufficient = input.clone();
        insufficient.available_base = Decimal::new(2, 2);
        assert!(matches!(
            claim(&observed(52), &insufficient),
            Err(StoreError::Invalid("SPOT_SALE_FIXED_DEBIT_UNPROVEN"))
        ));
        assert!(claim(&observed(52), &input).unwrap());
        assert!(!claim(&observed(52), &input).unwrap());

        tx.execute_batch("SAVEPOINT sale_rejected").unwrap();
        let reject = |evidence| {
            AccountStore::record_outcome_sql_transaction(
                &tx,
                Some(scope),
                &sale.intent_id,
                IntentState::Rejected,
                None,
                evidence,
                54,
            )
        };
        assert!(reject("exchange-explicit-rejection:50004").is_err());
        assert!(reject("exchange-explicit-rejection").is_err());
        let evidence = "exchange-explicit-rejection:51008";
        reject(evidence).unwrap();
        reject(evidence).unwrap();
        assert!(reject("exchange-explicit-rejection:51000").is_err());
        assert!(!claim(&observed(52), &input).unwrap());
        assert_eq!(
            tx.query_row::<String, _, _>(
                "SELECT state FROM risk_receipts WHERE intent_id='cash-sale'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
            "RELEASED"
        );
        let receipt =
            AccountStore::operation_sql(&tx, Some(scope), "local-terminal-release:cash-sale")
                .unwrap()
                .unwrap();
        assert_eq!(receipt.result_ref, evidence);
        assert_eq!(receipt.request_hash, sale.request_hash);
        assert_eq!(
            AccountStore::verify_cash_sale_inventory_sql(
                &tx,
                scope,
                &sale.instrument_id,
                &sale.plan,
            )
            .unwrap(),
            input.owned_base
        );
        tx.execute_batch("ROLLBACK TO sale_rejected; RELEASE sale_rejected")
            .unwrap();

        // Restart after a lost sale POST reply: preserve the original
        // local reservation and consume no second venue send claim.
        tx.execute_batch("SAVEPOINT sale_bad_post").unwrap();
        tx.execute(
            "UPDATE risk_receipts SET state='HELD' WHERE intent_id='cash-sale'",
            [],
        )
        .unwrap();
        assert!(matches!(
            AccountStore::recover_posting_sql_transaction(&tx, Some(scope), 54),
            Err(StoreError::Invalid(
                "UNIFIED_RECOVERY_ORIGINAL_POST_UNPROVEN"
            ))
        ));
        assert_eq!(
            tx.query_row::<String, _, _>(
                "SELECT state FROM intents WHERE intent_id='cash-sale'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
            "POSTING"
        );
        tx.execute_batch("ROLLBACK TO sale_bad_post; RELEASE sale_bad_post")
            .unwrap();
        assert_eq!(
            AccountStore::recover_posting_sql_transaction(&tx, Some(scope), 54).unwrap(),
            1
        );
        assert_eq!(
            AccountStore::recover_posting_sql_transaction(&tx, Some(scope), 55).unwrap(),
            0
        );
        assert_eq!(
            tx.query_row::<(String, String, i64), _, _>(
                "SELECT i.state,r.state,i.begin_post_at FROM intents i
                 JOIN risk_receipts r USING(installation_id,account_key,intent_id)
                 WHERE i.intent_id='cash-sale'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap(),
            ("UNKNOWN".into(), "UNKNOWN".into(), 53)
        );
        assert!(!claim(&observed(52), &input).unwrap());
        // Exercise both ordinary and explicitly zero fee sales, including
        // fills whose bill address is only supplied by later account history.
        for (fee, bill_address) in [
            (Decimal::new(-4, 5), "cash-sale-bill"),
            (Decimal::ZERO, "cash-sale-bill"),
            (Decimal::new(-4, 5), ""),
            (Decimal::ZERO, ""),
        ] {
            tx.execute_batch("SAVEPOINT sale_fee_case").unwrap();
            let mut sale_capture = capture.clone();
            sale_capture.cursor.watermark = 60;
            sale_capture.rows[0].client_order_id = sale.client_order_id.clone();
            sale_capture.rows[0].bill_id = bill_address.into();
            sale_capture.rows[0].sub_type = "2".into();
            sale_capture.rows[0].fill = crate::Fill {
                fill_id: "BTC-USDT:trade-2:order-2".into(),
                trade_id: "trade-2".into(),
                exchange_order_id: "order-2".into(),
                side: "sell".into(),
                qty: Decimal::new(4, 2),
                fee,
                time: 55,
                ..capture.rows[0].fill.clone()
            };
            let sale_page =
                AccountStore::bind_captured_fills_sql(&tx, Some(scope), &sale_capture).unwrap();
            AccountStore::record_source_fills_sql(&tx, Some(scope), &sale_page.fills).unwrap();
            AccountStore::record_spot_fill_sources_sql(&tx, scope.0, scope.1, &sale_capture, 60)
                .unwrap();
            let fill = sale_page.fills[0].clone();
            let effect = AccountStore::pending_fill_effect_sql(&tx, Some(scope), &fill).unwrap();
            let (reduced, _) =
                AccountStore::project_attributed_fill_sql(&tx, Some(scope), fill, effect, None)
                    .unwrap();
            assert_eq!(reduced.lots.len(), 1);
            assert_eq!(reduced.lots[0].remaining_qty, Decimal::new(599, 4) + fee);
            assert_eq!(reduced.lots[0].intent_id.as_deref(), Some("cash-intent"));
            AccountStore::record_position_lots_sql(&tx, Some(scope), &reduced.lots).unwrap();
            AccountStore::acknowledge_projected_fills_sql(
                &tx,
                Some(scope),
                &reduced.projected_fill_ids,
            )
            .unwrap();
            let fill = sale_page.fills[0].clone();
            let effect = AccountStore::pending_fill_effect_sql(&tx, Some(scope), &fill).unwrap();
            let (replay, _) =
                AccountStore::project_attributed_fill_sql(&tx, Some(scope), fill, effect, None)
                    .unwrap();
            assert!(replay.lots.is_empty());

            // A lost reply is recovered from the same signed order only.
            assert!(matches!(
                AccountStore::record_order_readback_sql(
                    &tx,
                    Some(scope),
                    &sale.intent_id,
                    "foreign-sale-order",
                    IntentState::Cancelled,
                    Decimal::new(4, 2),
                    56,
                ),
                Err(StoreError::Invalid(
                    "SPOT_ORDER_READBACK_FILL_IDENTITY_CONFLICT"
                ))
            ));
            // The signed order and complete fills are insufficient until the
            // independent fee bill is recorded by the original owner.
            AccountStore::record_order_readback_sql(
                &tx,
                Some(scope),
                &sale.intent_id,
                "order-2",
                IntentState::Cancelled,
                Decimal::new(4, 2),
                56,
            )
            .unwrap();
            AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &sale_page)
                .unwrap();
            AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &sale_capture.cursor).unwrap();
            let mut sale_bill = bill_page.clone();
            sale_bill.cursor.watermark = 60;
            sale_bill.rows[0].bill_id = "cash-sale-bill".into();
            sale_bill.rows[0].client_order_id = sale.client_order_id.clone();
            sale_bill.rows[0].order_id = "order-2".into();
            sale_bill.rows[0].trade_id = "trade-2".into();
            sale_bill.rows[0].bill_sub_type = "2".into();
            // The account bill arrives after the terminal order timestamp.
            sale_bill.rows[0].time = 61;
            sale_bill.rows[0].fee = Some(fee);
            sale_bill.rows[0].balance_change = Some(Decimal::new(-4, 2) + fee);
            AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &sale_bill.cursor).unwrap();
            let release = || {
                AccountStore::acknowledge_local_terminal_close_sql(
                    &tx,
                    Some(scope),
                    &sale.intent_id,
                    "order-2",
                    Decimal::new(4, 2),
                    56,
                    60,
                )
            };
            assert!(release().is_err());
            // A bill with no reported fee is not proof even if the fill's
            // canonical economic fee is already present.
            let mut missing_fee = sale_bill.clone();
            missing_fee.rows[0].fee = None;
            let missing =
                AccountStore::bind_captured_bills_sql(&tx, Some(scope), &missing_fee).unwrap();
            AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &missing).unwrap();
            assert!(release().is_err());
            let billed =
                AccountStore::bind_captured_bills_sql(&tx, Some(scope), &sale_bill).unwrap();
            AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &billed).unwrap();
            assert!(matches!(
                release(),
                Err(StoreError::Invalid("SPOT_SALE_FEE_BILL_AFTER_FRONTIER"))
            ));
            sale_bill.cursor.watermark = 62;
            AccountStore::upsert_source_cursor_sql(&tx, Some(scope), &sale_bill.cursor).unwrap();
            release().unwrap();
            release().unwrap();
            let replay =
                AccountStore::bind_captured_bills_sql(&tx, Some(scope), &sale_bill).unwrap();
            AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &replay).unwrap();
            release().unwrap();
            assert_eq!(
                tx.query_row::<String, _, _>(
                    "SELECT state FROM risk_receipts WHERE intent_id='cash-sale'",
                    [],
                    |r| r.get(0),
                )
                .unwrap(),
                "RELEASED"
            );
            // A contradictory later fee must not silently retain a green proof.
            sale_bill.rows[0].bill_id = "cash-sale-late-fee".into();
            sale_bill.rows[0].time = 63;
            sale_bill.rows[0].fee = Some(Decimal::new(-4, 5));
            sale_bill.rows[0].balance_change = Some(Decimal::new(-4004, 5));
            sale_bill.cursor.watermark = 64;
            let late = AccountStore::bind_captured_bills_sql(&tx, Some(scope), &sale_bill).unwrap();
            AccountStore::ingest_unified_source_page_sql(&tx, scope.0, scope.1, &late).unwrap();
            assert!(release().is_err());
            tx.execute_batch("ROLLBACK TO sale_fee_case; RELEASE sale_fee_case")
                .unwrap();
        }
        tx.execute_batch("ROLLBACK TO cash_recorded_fill; RELEASE cash_recorded_fill")
            .unwrap();

        // The same no-send rejection and RiskBook release used by Status
        // must settle a real HELD cash reserve without a venue call.
        assert!(
            AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "COMMAND_EXPIRED",
                101,
                false,
            )
            .unwrap()
        );
        let original =
            AccountStore::unsent_release_receipt_sql(&tx, Some(scope.0), scope.1, "cash-intent")
                .unwrap()
                .unwrap();
        let sequence: i64 = tx
            .query_row(
                "SELECT book_sequence FROM risk_meta WHERE campaign_id='cash-campaign'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let sequence = u64::try_from(sequence).unwrap();
        use sha2::{Digest, Sha256};
        let record_digest = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&original).unwrap())
        );
        let release = crate::account_worker::UnifiedFinanceBoundUnsent {
            campaign: "cash-campaign".into(),
            reservation_key: original.reservation_key,
            plan_sha256: original.plan_hash,
            expected_sequence: sequence,
            account_key: original.account_key,
            intent_id: original.intent_id,
            request_hash: original.request_hash,
            reason: original.reason,
            record_digest,
        };
        let settle = || {
            apply_original_unified_finance_transaction(
                &tx,
                scope.0,
                UnifiedFinanceWrite::ReleaseBoundUnsent {
                    request: release.clone(),
                },
            )
        };
        assert_eq!(settle().unwrap(), settle().unwrap());
        assert!(
            !AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "COMMAND_EXPIRED",
                102,
                false,
            )
            .unwrap()
        );
        for table in ["risk_entries", "risk_receipts"] {
            assert_eq!(
                tx.query_row::<String, _, _>(
                    &format!("SELECT state FROM {table} WHERE intent_id='cash-intent'"),
                    [],
                    |r| r.get(0),
                )
                .unwrap(),
                "RELEASED"
            );
        }
        assert_eq!(
            tx.query_row::<String, _, _>(
                "SELECT entry_reserved_usd FROM risk_meta WHERE campaign_id='cash-campaign'",
                [],
                |r| r.get(0),
            )
            .unwrap(),
            "0"
        );
        assert!(!AccountStore::unsent_before_reserve_sql(&tx, Some(scope), "cash-intent").unwrap());
        tx.execute_batch("ROLLBACK TO joint_cash_fixture; RELEASE joint_cash_fixture")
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
    for lookup in [
        crate::TradeIntentLookup::IntentId("cash-intent".into()),
        crate::TradeIntentLookup::ClientOrderId("cashclient".into()),
        crate::TradeIntentLookup::IdempotencyKey("cash-request".into()),
        crate::TradeIntentLookup::Reference("cashclient".into()),
    ] {
        let result = AccountStore::lookup_product_intent_sql(&db, scope, &lookup).unwrap();
        let Some(crate::TradeIntentReadback::CashSpot(readback)) = result else {
            panic!("expected immutable cash plan");
        };
        assert_eq!(readback.plan, intent.plan);
        assert_eq!(readback.plan_hash, intent.plan_hash);
        assert_eq!(readback.state, IntentState::Prepared);
    }
    assert!(
        AccountStore::read_cash_spot_intent_sql(&db, (scope.0, "another"), "cash-request")
            .unwrap()
            .is_none()
    );
    {
        let tx = db.transaction().unwrap();
        assert!(
            AccountStore::recovery_candidates_sql(&tx, scope, 16, 0, 99)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            AccountStore::recovery_candidates_sql(&tx, scope, 16, 0, 100).unwrap(),
            vec![crate::RecoveryCandidate {
                intent_id: "cash-intent".into(),
                deadline: 100,
            }]
        );
        tx.execute_batch("SAVEPOINT cash_no_send").unwrap();
        tx.execute(
            "INSERT INTO operation_receipts(
             installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
             VALUES(?1,?2,'risk-reserve:cash-intent','RISK_RESERVE_ATTEMPT',?3,'key',30)",
            params![scope.0, scope.1, intent.request_hash],
        )
        .unwrap();
        assert!(matches!(
            AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "COMMAND_EXPIRED",
                101,
                false,
            ),
            Err(StoreError::Invalid("SPOT_UNSENT_RESERVE_UNRESOLVED"))
        ));
        tx.execute_batch("ROLLBACK TO cash_no_send; RELEASE cash_no_send")
            .unwrap();
        assert!(
            AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "COMMAND_EXPIRED",
                101,
                false,
            )
            .unwrap()
        );
        assert!(AccountStore::unsent_before_reserve_sql(&tx, Some(scope), "cash-intent").unwrap());
        assert!(
            AccountStore::recovery_candidates_sql(&tx, scope, 16, 0, 102)
                .unwrap()
                .is_empty()
        );
        assert!(
            !AccountStore::reject_unsent_sql(
                &tx,
                Some(scope),
                "cash-intent",
                "COMMAND_EXPIRED",
                102,
                false,
            )
            .unwrap()
        );
        tx.rollback().unwrap();
    }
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
