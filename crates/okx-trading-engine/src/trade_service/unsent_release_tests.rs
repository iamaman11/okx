//! Current no-send release guards on the original installation owner.
//! Economic release/replay/cold-reopen assertions live in Native
//! changed_source and reserve_recovery contracts. Remote Inspect/CAS retries
//! and a second account acknowledgement are retired with the second owner.
use super::*;
use crate::accounts::native_trade_contracts::fixture::{NativeFixture, fixture};
use okx_trade_execution::{Decision, IntentPlan, NewIntent};
use rust_decimal::Decimal;
use serde_json::json;
use std::time::Duration;

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(3)
}
fn expired() -> Instant {
    Instant::now() - Duration::from_secs(1)
}

// Typed preparation establishes identity only. It cannot create an opening,
// reservation or permission; these tests stop before financial execution.
async fn prepared() -> (NativeFixture, StoredIntent) {
    let f = fixture().await;
    let account = f.config.account_key.wire();
    let definition = f
        .owner
        .ensure_manual_instance(deadline(), account.clone())
        .await
        .unwrap();
    let intent = f
        .owner
        .prepare_admission(
            deadline(),
            account,
            Decision {
                decision_id: "native_unsent_guard_decision".into(),
                instance_id: None,
                decision_at: jiff::Timestamp::now().as_millisecond(),
                input_digest: "b".repeat(64),
                policy_revision: 1,
                code_version: "a".repeat(40),
            },
            NewIntent {
                intent_id: "native_unsent_guard_intent".into(),
                idempotency_key: "native_unsent_guard_command".into(),
                request_hash: "b".repeat(64),
                client_order_id: "nativeunsentguard001".into(),
                deadline: jiff::Timestamp::now().as_millisecond() + 30_000,
                plan_hash: "d".repeat(64),
                policy_revision: 1,
                risk_increase: true,
                instrument_id: "BTC-USDT-SWAP".into(),
                plan: IntentPlan {
                    strategy_definition_id: definition.definition_id,
                    strategy_definition_version: definition.version,
                    strategy_parameters_digest: definition.parameters_digest,
                    operation: "open".into(),
                    side: "buy".into(),
                    position_side: "long".into(),
                    quantity: Decimal::ONE,
                    limit_price: Decimal::from(5),
                    stop_price: Some(Decimal::from(4)),
                    strategy_instance: "manual".into(),
                    planned_loss_usd: Decimal::ONE,
                    source_generation: 1,
                    private_source_generation: 1,
                    contract_value: Decimal::ONE,
                    inverse: false,
                    settlement_currency: "USDT".into(),
                },
            },
        )
        .await
        .unwrap();
    (f, intent)
}

#[tokio::test]
async fn ur02_authority_failure_keeps_known_identity_and_reason() {
    let (f, intent) = prepared().await;
    let capture = f._account.recorded_capture_gate.write().await;
    let before = f.owner.campaign_summary(f.campaign.clone()).await.unwrap();
    let requests = f.feed.requests.lock().unwrap().clone();
    for foreign in [false, true] {
        let mut authority = f.authority.clone();
        authority.state.installation_id = "another-installation".into();
        let governance = RwLock::new(if foreign {
            GovernanceState::Applied(authority)
        } else {
            GovernanceState::Unavailable
        });
        let jobs = f.owner.sql_timing().observed_jobs;
        let error = release_unsent(
            Environment::Real,
            &intent,
            UnsentReleaseDependencies {
                store: &f._account.execution.store,
                governance: &governance,
                sql_deadline: deadline,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            json!({
                "stage":"authority", "intent_id":intent.intent_id,
                "reservation_key":null,
                "reason_code":if foreign { "NATIVE_UNSENT_AUTHORITY_MISMATCH" } else { "AUTHORITY_UNAVAILABLE" },
            })
        );
        assert_eq!(
            f.owner.sql_timing().observed_jobs,
            jobs,
            "authority refusal cannot enter the financial owner"
        );
        assert_eq!(
            f.owner.campaign_summary(f.campaign.clone()).await.unwrap(),
            before
        );
        assert_eq!(*f.feed.requests.lock().unwrap(), requests);
        assert!(f.feed.outbound_posts.lock().unwrap().is_empty());
    }
    drop(capture);
    f.finish().await;
}

#[tokio::test]
async fn ur09_demo_release_is_inapplicable_before_authority_or_sql() {
    let (f, intent) = prepared().await;
    let capture = f._account.recorded_capture_gate.write().await;
    let governance = RwLock::new(GovernanceState::Unavailable);
    let before = f.owner.campaign_summary(f.campaign.clone()).await.unwrap();
    let requests = f.feed.requests.lock().unwrap().clone();
    let jobs = f.owner.sql_timing().observed_jobs;
    assert_eq!(
        release_unsent(
            Environment::Demo,
            &intent,
            UnsentReleaseDependencies {
                store: &f._account.execution.store,
                governance: &governance,
                sql_deadline: expired,
            }
        )
        .await
        .unwrap(),
        UnsentReleaseOutcome::NotApplicable
    );
    assert_eq!(f.owner.sql_timing().observed_jobs, jobs);
    assert_eq!(
        f.owner.campaign_summary(f.campaign.clone()).await.unwrap(),
        before
    );
    assert_eq!(*f.feed.requests.lock().unwrap(), requests);
    assert!(f.feed.outbound_posts.lock().unwrap().is_empty());
    drop(capture);
    f.finish().await;
}

#[tokio::test]
async fn cash_prepare_uses_original_owner_without_reserve_or_post() {
    use okx_trade_execution::{
        CashSpotIntentPlan, CashSpotPlanSources, IntentState, StoreError, TradeIntentLookup,
        TradeIntentReadback,
        risk::{CashSpotBuyInput, CashSpotBuyPlan, CashSpotOrderType, SpotBuyFeeCurrency},
    };

    let f = fixture().await;
    crate::accounts::native_trade_contracts::filled_fixture::install_fixture_opening(&f).await;
    let capture = f._account.recorded_capture_gate.write().await;
    let account = f.config.account_key.wire();
    let policy_revision = i64::try_from(f.authority.state.revision).unwrap();
    let definition = f
        .owner
        .plan_definition(deadline(), account.clone(), "manual".into(), false)
        .await
        .unwrap();
    let before = f.owner.campaign_summary(f.campaign.clone()).await.unwrap();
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
    let observed = jiff::Timestamp::now().as_millisecond();
    let sources = CashSpotPlanSources {
        reference_generation: "reference".into(),
        fee_generation: "fee".into(),
        reference_received_at_ms: observed,
        quote_received_at_ms: observed,
        quote_exchange_at_ms: observed,
        funds_received_at_ms: observed,
        fee_received_at_ms: observed,
        fee_exchange_at_ms: observed,
        observed_at_ms: observed,
    };
    let decision = Decision {
        decision_id: "native_cash_prepare_decision".into(),
        instance_id: None,
        decision_at: observed,
        input_digest: "b".repeat(64),
        policy_revision,
        code_version: "a".repeat(40),
    };
    let mut intent = NewIntent {
        intent_id: "native_cash_prepare_intent".into(),
        idempotency_key: "native_cash_prepare_command".into(),
        request_hash: "b".repeat(64),
        client_order_id: "nativecashprepare001".into(),
        deadline: observed + 30_000,
        plan_hash: String::new(),
        policy_revision,
        risk_increase: true,
        instrument_id: "BTC-USDT".into(),
        plan: CashSpotIntentPlan::manual_buy(
            purchase,
            definition,
            Decimal::from(95),
            20,
            Decimal::from(101),
            sources,
        )
        .unwrap(),
    };
    intent.plan_hash = intent
        .cash_plan_hash(f.owner.installation_id(), &account)
        .unwrap();
    let prepare = |candidate: NewIntent<CashSpotIntentPlan>| {
        f.owner.prepare_cash_spot_admission(
            deadline(),
            account.clone(),
            decision.clone(),
            candidate,
        )
    };
    let saved = prepare(intent.clone()).await.unwrap();
    assert_eq!(saved.state, IntentState::Prepared);
    assert_eq!(saved.plan_hash, intent.plan_hash);
    assert_eq!(saved.plan, intent.plan);
    let replay = prepare(intent.clone()).await.unwrap();
    assert_eq!(replay.intent_id, saved.intent_id);
    assert_eq!(replay.revision, saved.revision);

    let mut conflicting = intent.clone();
    conflicting.request_hash = "c".repeat(64);
    assert!(matches!(
        prepare(conflicting).await,
        Err(StoreError::Invalid("IDEMPOTENCY_CONFLICT"))
    ));

    let mut stale = intent.clone();
    stale.intent_id = "native_cash_prepare_stale".into();
    stale.idempotency_key = "native_cash_prepare_stale_command".into();
    let at = observed - 6_000;
    stale.plan.sources = CashSpotPlanSources {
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
    stale.plan_hash = stale
        .cash_plan_hash(f.owner.installation_id(), &account)
        .unwrap();
    assert!(matches!(
        prepare(stale.clone()).await,
        Err(StoreError::Invalid("SPOT_PREPARE_SOURCE_STALE"))
    ));
    assert!(
        f.owner
            .lookup_product_intent(
                account.clone(),
                TradeIntentLookup::IntentId(stale.intent_id),
                deadline(),
            )
            .await
            .unwrap()
            .is_none()
    );
    let read = f
        .owner
        .lookup_product_intent(
            account,
            TradeIntentLookup::IntentId(saved.intent_id.clone()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        read,
        TradeIntentReadback::CashSpot(read) if read.plan_hash == saved.plan_hash
    ));
    assert_eq!(
        f.owner.campaign_summary(f.campaign.clone()).await.unwrap(),
        before
    );
    // The existing Cancel command must retire a prepared cash order
    // through the original writer, and replay must only reconcile.
    let request = crate::trade_service::TradeRequest::Cancel {
        idempotency_key: "native_cash_cancel_001".into(),
        reference: saved.intent_id.clone(),
    };
    for _ in 0..2 {
        f.trade
            .cancel(
                &f._account,
                "native_cash_cancel_001",
                &saved.intent_id,
                &request,
            )
            .await
            .unwrap();
    }
    let cancelled = f
        .owner
        .lookup_product_intent(
            f.config.account_key.wire(),
            TradeIntentLookup::IntentId(saved.intent_id),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        cancelled,
        TradeIntentReadback::CashSpot(read) if read.state == IntentState::Rejected
    ));
    assert_eq!(
        f.owner.campaign_summary(f.campaign.clone()).await.unwrap(),
        before
    );
    assert!(f.feed.outbound_posts.lock().unwrap().is_empty());
    drop(capture);
    f.finish().await;
}
