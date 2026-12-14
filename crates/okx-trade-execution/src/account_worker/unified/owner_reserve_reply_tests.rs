//! COMMIT -> reply loss on the real fresh installation writer. Source DTOs
//! are component fixtures passed through original typed owner commands; this
//! does not claim public Execute/REST/census producer coverage or a venue ACK.
use super::{
    CensusObservedAtMs, CensusReadFloorMs, NativePostDecision, NativePostRequest,
    NativeReserveDecision, NativeReserveRequest, ReportedOpeningCensus, ReportedRiskCensus,
    UnifiedFinanceHandle,
    owner_financial_reply_tests::{INSTALLATION, account, campaign, fresh},
};
use crate::risk::model::{PostAccountRead, PostCausalProof};
use crate::{
    AccountNavSnapshot, AccountStore, CentralReceipt, CentralReceiptView, Decision,
    EntryAdmissionEvidence, EntryQuoteEvidence, IngestPage, IntentPlan, IntentState, NewIntent,
    SourceCursor, StoreError, TradeIntentLookup,
};
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

const INTENT: &str = "reply_intent_001";
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}
fn now() -> i64 {
    super::opening_ingress::owner_now_ms().unwrap()
}
fn reservation() -> String {
    format!("3:okx4:real64:{}9:reply_run16:{INTENT}", "a".repeat(64))
}
fn census(at: i64) -> ReportedRiskCensus {
    ReportedRiskCensus {
        source_digest: "d".repeat(64),
        generated_at_ms: CensusObservedAtMs::new(at).unwrap(),
        read_floor_ms: CensusReadFloorMs::new(at).unwrap(),
        occupied: BTreeMap::from([(account(), "0".into())]),
        cumulative_loss_usd: BTreeMap::from([(account(), "0".into())]),
    }
}
fn reserve_census(request: &NativeReserveRequest) -> ReportedRiskCensus {
    let mut reported = census(now());
    // The typed conversion was captured before the later persisted NAV;
    // keep this actual fixture source floor on replay instead of claiming a
    // newer financial observation merely because the envelope is newer.
    reported.read_floor_ms = CensusReadFloorMs::new(request.conversion_observed_at_ms).unwrap();
    reported
}
async fn ingest_empty_history(owner: &UnifiedFinanceHandle, at: i64) {
    // Empty captured source DTOs enter through the same owner ingestion and
    // original baseline sealing used in production. No hand-written source,
    // readiness, opening, authority, HELD or POSTED SQL rows.
    for (source, partition) in [
        ("fills", "SPOT"),
        ("fills", "MARGIN"),
        ("fills", "SWAP"),
        ("fills", "FUTURES"),
        ("fills", "OPTION"),
        ("bills", "account"),
    ] {
        owner
            .ingest_source_page(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                account(),
                IngestPage {
                    cursor: Some(SourceCursor {
                        source: source.into(),
                        stream_partition: partition.into(),
                        cursor: String::new(),
                        watermark: at,
                        generation: 1,
                        coverage_gaps: String::new(),
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
}
async fn nav(owner: &UnifiedFinanceHandle, at: i64) {
    // This component fixture has no venue fills or bills between phases.
    ingest_empty_history(owner, at).await;
    owner
        .project_account_nav(
            std::time::Instant::now() + std::time::Duration::from_secs(10),
            account(),
            AccountNavSnapshot {
                as_of: at,
                generation: 1,
                source_version: "reply_source_v1".into(),
                source_ref: "a".repeat(64),
                equity_usd: Decimal::from(100),
                balances: vec![("USDT".into(), Decimal::from(100))],
                complete: true,
            },
        )
        .await
        .unwrap();
}

pub(super) async fn setup() -> (PathBuf, UnifiedFinanceHandle, NativeReserveRequest) {
    setup_inner(true, false, None).await
}

pub(super) async fn setup_with_origin(
    request_id: &str,
) -> (PathBuf, UnifiedFinanceHandle, NativeReserveRequest) {
    setup_inner(true, false, Some(request_id)).await
}

pub(super) async fn setup_before_reserve_attempt()
-> (PathBuf, UnifiedFinanceHandle, NativeReserveRequest) {
    setup_inner(false, false, None).await
}

async fn setup_inner(
    mark_attempt: bool,
    deny_order_limit: bool,
    request_id: Option<&str>,
) -> (PathBuf, UnifiedFinanceHandle, NativeReserveRequest) {
    let (root, owner) = fresh().await;
    let started = owner
        .campaign_summary(campaign())
        .await
        .unwrap()
        .campaign_started_at_ms
        .unwrap() as i64;
    while now() <= started {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let through = now();
    ingest_empty_history(&owner, through).await;
    let (consumed, proof) = owner
        .seal_captured_campaign_baseline(deadline(), account(), campaign(), started, through)
        .await
        .unwrap();
    assert_eq!(consumed, Decimal::ZERO);
    let mut opening = crate::risk::NativeOpeningSource {
        campaign_id: campaign(),
        limit_usd: "20".into(),
        consumed_usd: consumed.to_string(),
        source_digest: String::new(),
        as_of_ms: through as u64,
        campaign_started_at_ms: started as u64,
        accounts: vec![crate::risk::NativeOpeningAccount {
            account_key: account(),
            history_from_ms: started as u64,
            history_through_ms: through as u64,
            consumed_entry_usd: consumed.to_string(),
            order_history_complete: true,
            fill_history_complete: true,
            bill_history_complete: true,
            finance_provenance_sealed: true,
            source_digest: proof,
        }],
    };
    opening.source_digest = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(
                "okx.campaign-entry-opening/v1",
                &opening.campaign_id,
                &opening.limit_usd,
                &opening.consumed_usd,
                opening.campaign_started_at_ms,
                opening.as_of_ms,
                &opening.accounts,
            ))
            .unwrap()
        )
    );
    let reported = census(through);
    let opening_census = ReportedOpeningCensus {
        source_digest: reported.source_digest,
        generated_at_ms: reported.generated_at_ms.raw_millis(),
        read_floor_ms: reported.read_floor_ms.raw_millis(),
        occupied: reported.occupied,
        cumulative_loss_usd: reported.cumulative_loss_usd,
    };
    // An expired original command is refused before enqueue, even with a
    // valid opening packet. Do not silently mint a fresh SQL deadline.
    let timing = owner.sql_timing();
    assert!(matches!(
        owner
            .install_reported_opening(Instant::now(), opening.clone(), opening_census.clone())
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert_eq!(owner.sql_timing().observed_jobs, timing.observed_jobs);
    assert_eq!(
        owner.sql_timing().expired_before_enqueue,
        timing.expired_before_enqueue + 1
    );
    owner
        .install_reported_opening(deadline(), opening, opening_census)
        .await
        .unwrap();
    owner.verify_live_authority(deadline()).await.unwrap();

    let definition = owner
        .ensure_manual_instance(deadline(), account())
        .await
        .unwrap();
    let at = now();
    let stored = owner
        .prepare_admission_with_invocation(
            deadline(),
            account(),
            Decision {
                decision_id: "reply_decision_001".into(),
                instance_id: Some("manual".into()),
                decision_at: at,
                input_digest: "c".repeat(64),
                policy_revision: 1,
                code_version: "a".repeat(40),
            },
            NewIntent {
                plan: IntentPlan {
                    strategy_definition_id: definition.definition_id,
                    strategy_definition_version: definition.version,
                    strategy_parameters_digest: definition.parameters_digest,
                    contract_value: Decimal::new(1, 2),
                    inverse: false,
                    settlement_currency: "USDT".into(),
                    position_side: "long".into(),
                    private_source_generation: 1,
                    operation: "open".into(),
                    side: "buy".into(),
                    quantity: Decimal::new(1, 1),
                    limit_price: Decimal::from(1000),
                    stop_price: Some(Decimal::from(900)),
                    strategy_instance: "manual".into(),
                    planned_loss_usd: if deny_order_limit {
                        Decimal::from(3)
                    } else {
                        Decimal::new(1, 1)
                    },
                    source_generation: 1,
                },
                intent_id: INTENT.into(),
                idempotency_key: "reply_prepare_001".into(),
                request_hash: "f".repeat(64),
                client_order_id: "replyclient001".into(),
                deadline: at + 30_000,
                plan_hash: "e".repeat(64),
                policy_revision: 1,
                risk_increase: true,
                instrument_id: "BTC-USDT-SWAP".into(),
            },
            None,
            request_id.map(str::to_owned),
        )
        .await
        .unwrap();
    let quote = EntryQuoteEvidence {
        schema: "okx.entry-known-quote/v1".into(),
        account_key: account(),
        installation_id: INSTALLATION.into(),
        intent_id: INTENT.into(),
        plan_hash: stored.plan_hash.clone(),
        policy_revision: 1,
        instrument_id: stored.instrument_id,
        quantity: stored.plan.quantity,
        limit_price: stored.plan.limit_price,
        contract_value: stored.plan.contract_value,
        fee_rate: Decimal::new(5, 4),
        maker_rate: "-0.0002".into(),
        taker_rate: "0.0005".into(),
        fee_level: "Lv1".into(),
        fee_exchange_at: at,
        usd_per_usdt: Decimal::ONE,
        notional_usdt: Decimal::ONE,
        fee_usdt: Decimal::new(5, 4),
        total_usdt: Decimal::new(10005, 4),
        total_usd: Decimal::new(10005, 4),
        fee_generation: format!(
            "sha256:{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    "BTC-USDT-SWAP",
                    "reply_reference",
                    "Lv1",
                    "-0.0002",
                    "0.0005",
                    true,
                ))
                .unwrap()
            )
        ),
        reference_generation: "reply_reference".into(),
        fee_received_at: at,
        conversion_digest: "b".repeat(64),
        conversion_received_at: at,
        observed_at: at,
    };
    let admission = EntryAdmissionEvidence {
        schema: "okx.entry-admission/v2".into(),
        account_key: account(),
        installation_id: INSTALLATION.into(),
        intent_id: INTENT.into(),
        plan_hash: stored.plan_hash.clone(),
        quote_digest: format!("{:x}", Sha256::digest(serde_json::to_vec(&quote).unwrap())),
        admission_usd_per_usdt: Decimal::ONE,
        other_entry_costs_upper_usd: Decimal::ZERO,
        entry_upper_usd: quote.total_usd,
        entry_proof_digest: "f".repeat(64),
        observed_at: at,
    };
    owner
        .bind_entry_evidence(deadline(), account(), quote, Some(admission))
        .await
        .unwrap();
    if mark_attempt {
        owner
            .mark_reserve_attempt(deadline(), account(), INTENT.into(), reservation())
            .await
            .unwrap();
    }
    nav(&owner, now()).await;
    let request = NativeReserveRequest {
        venue: "okx".into(),
        uid: "a".repeat(64),
        run_id: crate::account_worker::AdmissionRunId::new("reply_run".into()).unwrap(),
        intent_id: crate::account_worker::AdmissionIntentId::new(INTENT.into()).unwrap(),
        strategy_id: "manual".into(),
        instrument_id: "BTC-USDT-SWAP".into(),
        plan_sha256: stored.plan_hash,
        entry_proof_digest: "f".repeat(64),
        conversion_digest: "b".repeat(64),
        conversion_rate: "1".into(),
        loss_usdt: crate::risk::UsdtLoss::parse(if deny_order_limit { "3" } else { "0.1" })
            .unwrap(),
        loss_usd: crate::risk::UsdLoss::parse(if deny_order_limit { "3" } else { "0.1" }).unwrap(),
        entry_upper_usd: crate::risk::UsdEntryUpper::parse("1.0005").unwrap(),
        native_incarnation: "f".repeat(32),
        conversion_observed_at_ms: at,
        policy_revision: 1,
    };
    assert!(
        owner
            .reservation_receipt(
                account(),
                INTENT.into(),
                CentralReceiptView::Retained,
                deadline()
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        owner
            .campaign_summary(campaign())
            .await
            .unwrap()
            .global_reserved_usdt,
        "0"
    );
    (root, owner, request)
}

fn held(decision: NativeReserveDecision) -> (CentralReceipt, u64) {
    let NativeReserveDecision::Held {
        receipt,
        book_sequence,
        policy_revision,
    } = decision
    else {
        panic!("source-complete reserve denied");
    };
    assert_eq!(policy_revision, 1);
    assert_eq!(receipt.reservation_key, reservation());
    assert_eq!(receipt.account_key, account());
    assert_eq!(receipt.installation_id, INSTALLATION);
    assert_eq!(receipt.intent_id, INTENT);
    assert_eq!(receipt.instance_id.as_deref(), Some("manual"));
    assert_eq!(receipt.plan_hash, "e".repeat(64));
    assert_eq!(receipt.policy_revision, 1);
    assert_eq!(receipt.requested_loss_usd, Decimal::new(1, 1));
    assert_eq!(receipt.conversion_digest, "b".repeat(64));
    assert_eq!(
        receipt.receipt_hash,
        "ec6f1918c40f423a7cf5e294ed67e8443641cb9e244e684a7f105266bc3f137d"
    );
    (receipt, book_sequence)
}

async fn assert_durable(owner: &UnifiedFinanceHandle, receipt: &CentralReceipt, posted: bool) {
    let retained = owner
        .reservation_receipt(
            account(),
            INTENT.into(),
            CentralReceiptView::Retained,
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(retained).unwrap(),
        serde_json::to_value(receipt).unwrap()
    );
    let intent = owner
        .lookup_intent(
            account(),
            TradeIntentLookup::IntentId(INTENT.into()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        intent.state,
        if posted {
            IntentState::Posting
        } else {
            IntentState::Reserved
        }
    );
    let summary = owner.campaign_summary(campaign()).await.unwrap();
    assert_eq!(summary.global_reserved_usdt, "0.1");
    assert_eq!(summary.reserved_loss_usd, "0.1");
    assert_eq!(summary.reserved_entry_usd, "1.0005");
    assert_eq!(summary.consumed_entry_usd, "0");
    assert_eq!(summary.consumed_loss_usd, "0");
    let expected = if posted { "POSTED" } else { "HELD" };
    assert_eq!(
        owner
            .stopped_inspect_reservation(campaign(), reservation(), receipt.plan_hash.clone())
            .await
            .unwrap()
            .unwrap()
            .state,
        expected
    );
    let (entries, receipts, begin_post) = owner.submit(|db| {
        Ok((
            db.query_row::<i64,_,_>("SELECT COUNT(*) FROM risk_entries", [], |r| r.get(0))?,
            db.query_row::<i64,_,_>("SELECT COUNT(*) FROM risk_receipts", [], |r| r.get(0))?,
            db.query_row::<Option<i64>,_,_>("SELECT begin_post_at FROM intents WHERE installation_id=?1 AND account_key=?2 AND intent_id=?3", rusqlite::params![INSTALLATION,account(),INTENT], |r| r.get(0))?,
        ))
    }).await.unwrap();
    assert_eq!((entries, receipts), (1, 1));
    assert_eq!(begin_post.is_some(), posted);
    // The same read-only snapshot feeds the public operation explanation.
    // Exercise it after the COMMIT/reply-loss boundary and again after reopen;
    // inspection cannot construct a replacement venue-send capability.
    let explanation = owner
        .inspect_intent_operation(deadline(), account(), INTENT.into())
        .await
        .unwrap();
    assert_eq!(explanation.intent.unwrap().state, intent.state);
    assert_eq!(explanation.begin_post_at_ms.is_some(), posted);
    assert_eq!(
        explanation.reservation.unwrap().receipt_hash,
        receipt.receipt_hash
    );
    assert!(explanation.unsent.is_none());
}

async fn post(owner: &UnifiedFinanceHandle, sequence: u64, held_at: Instant) -> NativePostRequest {
    // A new source observation follows the actual HELD commit. The original
    // post binder still checks the persisted NAV, policy and causal fence.
    let preceding_tick = now();
    let tick_deadline = deadline();
    while now() <= preceding_tick {
        assert!(
            Instant::now() < tick_deadline,
            "owner clock did not advance"
        );
        tokio::task::yield_now().await;
    }
    let started = held_at.elapsed().as_millis() as u64;
    let at = now();
    nav(owner, at).await;
    let completed = held_at.elapsed().as_millis() as u64;
    NativePostRequest {
        strategy_finance: None,
        reservation_key: crate::account_worker::AdmissionReservationKey::new(reservation())
            .unwrap(),
        plan_sha256: "e".repeat(64),
        source_proof_digest: "b".repeat(64),
        policy_revision: 1,
        expected_sequence: sequence,
        census: census(at),
        causal: PostCausalProof {
            reserve_anchor: reservation(),
            native_incarnation: "f".repeat(32),
            elapsed_to_proof_ms: held_at.elapsed().as_millis() as u64,
            account_reads: vec![PostAccountRead {
                account_key: account(),
                private_generation: 1,
                source_read_id: "1".repeat(64),
                content_digest: "c".repeat(64),
                started_after_held_ms: started,
                completed_after_held_ms: completed,
            }],
        },
    }
}
fn enqueue<F: Future>(future: Pin<&mut F>) {
    assert!(matches!(
        future.poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
}
async fn close(owner: UnifiedFinanceHandle) {
    let mut stopped = owner.termination_signal();
    drop(owner);
    if !*stopped.borrow() {
        tokio::time::timeout(Duration::from_secs(5), stopped.changed())
            .await
            .unwrap()
            .unwrap();
    }
    assert!(*stopped.borrow());
}
pub(super) async fn cleanup(root: PathBuf, owner: UnifiedFinanceHandle) {
    close(owner).await;
    assert_eq!(
        root.parent().unwrap().canonicalize().unwrap(),
        std::env::temp_dir().canonicalize().unwrap()
    );
    assert!(
        root.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("okx-fresh-financial-reply-")
    );
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn cohort_readiness_preserves_completed_account_on_later_scope_refusal() {
    let (root, owner) = fresh().await;
    let from = owner
        .campaign_summary(campaign())
        .await
        .unwrap()
        .campaign_started_at_ms
        .unwrap() as i64;
    let initial = now().max(from + 1);
    let advanced = initial + 1;
    ingest_empty_history(&owner, initial).await;
    owner
        .seal_captured_campaign_baseline(deadline(), account(), campaign(), from, initial)
        .await
        .unwrap();
    ingest_empty_history(&owner, advanced).await;
    let duplicate = owner
        .refresh_campaign_cohort_readiness(
            deadline(),
            vec![account(), account()],
            campaign(),
            from,
            advanced,
        )
        .await;
    assert!(matches!(
        duplicate,
        Err(StoreError::Invalid("ENTRY_OPENING_COHORT_INVALID"))
    ));
    // The existing verifier's three-second coverage allowance distinguishes
    // the old watermark from the newly captured one without a raw SQL write.
    let target = advanced + 3_000;
    assert!(matches!(
        owner
            .verify_campaign_cohort_readiness(
                deadline(),
                vec![account()],
                campaign(),
                from,
                target,
            )
            .await,
        Err(StoreError::CampaignReadiness(_))
    ));
    let foreign = format!("okx:real:{}", "b".repeat(64));
    let before = owner.sql_timing().observed_jobs;
    let refused = owner
        .refresh_campaign_cohort_readiness(
            deadline(),
            vec![account(), foreign.clone()],
            campaign(),
            from,
            advanced,
        )
        .await;
    assert!(matches!(
        refused,
        Err(StoreError::Invalid("UNIFIED_SOURCE_ACCOUNT_NOT_FOUND"))
    ));
    assert_eq!(owner.sql_timing().observed_jobs, before + 1);
    owner
        .verify_campaign_cohort_readiness(deadline(), vec![account()], campaign(), from, target)
        .await
        .unwrap();
    assert!(
        owner
            .verify_campaign_cohort_readiness(deadline(), vec![foreign], campaign(), from, target,)
            .await
            .is_err()
    );
    cleanup(root, owner).await;
}

#[tokio::test]
async fn risk_book_contract_first_denial_survives_replay_reopen_and_rejects_corruption() {
    let (root, owner, request) = setup_inner(false, true, None).await;
    let before = serde_json::to_value(owner.campaign_summary(campaign()).await.unwrap()).unwrap();
    assert!(matches!(
        owner
            .reserve_reported(
                std::time::Instant::now(),
                campaign(),
                request.clone(),
                reserve_census(&request)
            )
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    let expired = owner
        .inspect_intent_operation(deadline(), account(), INTENT.into())
        .await
        .unwrap();
    assert!(expired.reservation.is_none());
    assert!(expired.budget_denial.is_none());
    assert!(expired.begin_post_at_ms.is_none());
    assert_eq!(
        serde_json::to_value(owner.campaign_summary(campaign()).await.unwrap()).unwrap(),
        before
    );
    let NativeReserveDecision::Denied { reason } = owner
        .reserve_reported(
            std::time::Instant::now() + std::time::Duration::from_secs(10),
            campaign(),
            request.clone(),
            reserve_census(&request),
        )
        .await
        .unwrap()
    else {
        panic!("order loss above policy must be denied")
    };
    assert_eq!(reason, "ORDER_OR_STRATEGY_RISK_LIMIT");
    let marker = owner
        .operation(deadline(), account(), format!("risk-reserve:{INTENT}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(marker.kind, "RISK_RESERVE_ATTEMPT");
    assert_eq!(marker.result_ref, reservation());
    let inspect = owner
        .inspect_intent_operation(deadline(), account(), INTENT.into())
        .await
        .unwrap();
    assert!(inspect.reservation.is_none());
    assert!(inspect.begin_post_at_ms.is_none());
    let first = inspect.budget_denial.unwrap();
    assert_eq!(first.account_key, account());
    assert_eq!(first.campaign_id, campaign());
    assert_eq!(first.reason, reason);
    assert_eq!(first.requested_entry_usd, "1.0005");
    assert_eq!(first.requested_loss_usd, "3");
    assert_eq!(first.remaining_entry_usd, before["remaining_entry_usd"]);
    assert_eq!(first.remaining_loss_usd, before["remaining_loss_usd"]);
    let expected = serde_json::to_value(&first).unwrap();
    // Re-submit the original command with a new envelope; it must not rewrite
    // the first decision's observations or pretend they describe today's book.
    let mut repeated_census = reserve_census(&request);
    repeated_census.source_digest = "c".repeat(64);
    assert!(matches!(
        owner
            .reserve_reported(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                campaign(),
                request.clone(),
                repeated_census
            )
            .await
            .unwrap(),
        NativeReserveDecision::Denied { .. }
    ));
    let repeated = owner
        .inspect_intent_operation(deadline(), account(), INTENT.into())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(repeated.budget_denial.unwrap()).unwrap(),
        expected
    );
    let after = serde_json::to_value(owner.campaign_summary(campaign()).await.unwrap()).unwrap();
    for field in [
        "reserved_entry_usd",
        "global_reserved_usdt",
        "remaining_entry_usd",
        "remaining_loss_usd",
    ] {
        assert_eq!(after[field], before[field], "denial changed {field}");
    }
    close(owner).await;
    let owner = UnifiedFinanceHandle::open_native(root.clone(), INSTALLATION.into())
        .await
        .unwrap();
    let reopened = owner
        .inspect_intent_operation(deadline(), account(), INTENT.into())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(reopened.budget_denial.unwrap()).unwrap(),
        expected
    );
    assert!(
        owner
            .inspect_intent_operation(
                deadline(),
                format!("okx:real:{}", "b".repeat(64)),
                INTENT.into()
            )
            .await
            .is_err()
    );
    // Corrupt only this isolated test database through its sole owner: a broken
    // evidence record must be reported as unreadable, never mixed with facts.
    owner.submit(|db| {
        db.execute("UPDATE operation_receipts SET result_ref='{}' WHERE installation_id=?1 AND account_key=?2 AND operation_id=?3",
            rusqlite::params![INSTALLATION, account(), format!("reserve-denied:{INTENT}")])?;
        Ok(())
    }).await.unwrap();
    assert!(matches!(
        owner
            .inspect_intent_operation(deadline(), account(), INTENT.into())
            .await,
        Err(StoreError::Invalid("NATIVE_DENIAL_EVIDENCE_INVALID"))
    ));
    cleanup(root, owner).await;
}

async fn assert_no_second_send(
    owner: &UnifiedFinanceHandle,
    request: NativePostRequest,
    sends: &AtomicUsize,
) {
    let mut current = request.clone();
    current.expected_sequence = owner
        .campaign_summary(campaign())
        .await
        .unwrap()
        .book_sequence;
    // Exact replay first hits the book CAS. Even learning the latest sequence
    // cannot turn the durable POSTED row into a new ephemeral send claim.
    for (retry, expected) in [
        (request, "STALE_SESSION_OR_BOOK_SEQUENCE"),
        (current, "INTENT_ALREADY_POSTED_OR_RESOLVED"),
    ] {
        match owner
            .begin_post_reported(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                campaign(),
                retry,
            )
            .await
        {
            Err(StoreError::Invalid(reason)) => assert_eq!(reason, expected),
            Err(error) => panic!("wrong replay failure: {error}"),
            Ok(NativePostDecision::Authorized { claim, .. }) => {
                claim
                    .send(|| async {
                        sends.fetch_add(1, Ordering::SeqCst);
                    })
                    .await;
                panic!("replayed BeginPost minted a second send capability");
            }
            Ok(NativePostDecision::Denied { reason }) => {
                panic!("expected original once-CAS rejection: {reason}")
            }
        }
    }
}

#[tokio::test]
async fn risk_book_contract_fresh_owner_reserve_commit_lost_reply_exact_readback_once_send() {
    let (root, owner, request) = setup_before_reserve_attempt().await;
    let operation = format!("risk-reserve:{INTENT}");
    assert!(
        owner
            .operation(deadline(), account(), operation.clone())
            .await
            .unwrap()
            .is_none()
    );
    // A refused census must leave neither an attempt nor a reserve.
    let mut invalid = reserve_census(&request);
    invalid.source_digest.clear();
    assert!(
        owner
            .reserve_reported(deadline(), campaign(), request.clone(), invalid)
            .await
            .is_err()
    );
    assert!(
        owner
            .operation(deadline(), account(), operation.clone())
            .await
            .unwrap()
            .is_none()
    );
    let (committed_tx, committed_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let original = request.clone();
    let reported = reserve_census(&original);
    let mut caller = Box::pin(owner.submit(move |db| {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        super::require_verified_live_finance_authority(&tx, INSTALLATION)?;
        let decision = super::native_admission::reserve_reported_sql(
            &tx,
            INSTALLATION,
            &campaign(),
            original,
            reported,
            now(),
        )?;
        tx.commit()
            .map_err(|_| StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY"))?;
        let NativeReserveDecision::Held {
            ref receipt,
            book_sequence,
            ..
        } = decision
        else {
            panic!("reserve denied");
        };
        // COMMIT has returned and owner submit cannot deliver the reply yet.
        committed_tx
            .send((receipt.clone(), book_sequence, Instant::now()))
            .unwrap();
        release_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| StoreError::Invalid("TEST_RESERVE_REPLY_BARRIER_TIMEOUT"))?;
        Ok(decision)
    }));
    enqueue(caller.as_mut());
    let (receipt, sequence, held_at) = committed_rx.await.unwrap();
    drop(caller);
    release_tx.send(()).unwrap();
    let marker = owner
        .operation(deadline(), account(), operation.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(marker.kind, "RISK_RESERVE_ATTEMPT");
    assert_eq!(marker.result_ref, reservation());
    let (golden, repeated_sequence) = held(
        owner
            .reserve_reported(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                campaign(),
                request.clone(),
                reserve_census(&request),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        serde_json::to_value(&receipt).unwrap(),
        serde_json::to_value(&golden).unwrap()
    );
    assert_eq!(sequence, repeated_sequence);
    let replayed_marker = owner
        .operation(deadline(), account(), operation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replayed_marker.kind, marker.kind);
    assert_eq!(replayed_marker.request_hash, marker.request_hash);
    assert_eq!(replayed_marker.result_ref, marker.result_ref);
    assert_eq!(replayed_marker.committed_at, marker.committed_at);
    assert_durable(&owner, &golden, false).await;

    // Original scoped receipt replay rejects foreign account, revision and
    // receipt hash; even committing these failed checks changes no money.
    let original = golden.clone();
    owner
        .submit(move |db| {
            let tx = db.transaction()?;
            for variant in 0..3 {
                let mut foreign = original.clone();
                match variant {
                    0 => foreign.account_key = format!("okx:real:{}", "b".repeat(64)),
                    1 => foreign.policy_revision += 1,
                    _ => foreign.receipt_hash = "0".repeat(64),
                }
                assert!(
                    AccountStore::reserve_sql_transaction(
                        &tx,
                        Some((INSTALLATION, &account())),
                        &foreign,
                        now()
                    )
                    .is_err()
                );
            }
            tx.commit()?;
            Ok(())
        })
        .await
        .unwrap();
    assert_durable(&owner, &golden, false).await;
    close(owner).await;
    let owner = UnifiedFinanceHandle::open_native(root.clone(), INSTALLATION.into())
        .await
        .unwrap();
    assert_durable(&owner, &golden, false).await;
    let reported = reserve_census(&request);
    let (reopened, replay_sequence) = held(
        owner
            .reserve_reported(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                campaign(),
                request,
                reported,
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        serde_json::to_value(reopened).unwrap(),
        serde_json::to_value(&golden).unwrap()
    );
    assert_eq!(replay_sequence, sequence);
    let post = post(&owner, sequence, held_at).await;
    assert!(matches!(
        owner
            .begin_post_reported(std::time::Instant::now(), campaign(), post.clone())
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert_durable(&owner, &golden, false).await;
    let NativePostDecision::Authorized { claim, .. } = owner
        .begin_post_reported(
            std::time::Instant::now() + std::time::Duration::from_secs(10),
            campaign(),
            post.clone(),
        )
        .await
        .unwrap()
    else {
        panic!("first post denied");
    };
    assert!(claim.matches(INSTALLATION, &account(), INTENT, &golden.plan_hash));
    let sends = Arc::new(AtomicUsize::new(0));
    claim
        .send(|| async {
            sends.fetch_add(1, Ordering::SeqCst);
        })
        .await;
    assert_no_second_send(&owner, post, &sends).await;
    assert_eq!(sends.load(Ordering::SeqCst), 1);
    assert_durable(&owner, &golden, true).await;
    cleanup(root, owner).await;
}

#[tokio::test]
async fn risk_book_contract_campaign_add_strategy_preserves_original_held_reservation() {
    use crate::account_worker::{
        NativeCampaignAccountPolicy, NativeCampaignPolicy, NativeCampaignStrategyPolicy,
        StrategyMutationCommand,
    };
    let (root, owner, request) = setup().await;
    let reported = reserve_census(&request);
    let (receipt, sequence) = held(
        owner
            .reserve_reported(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                campaign(),
                request,
                reported,
            )
            .await
            .unwrap(),
    );
    assert_durable(&owner, &receipt, false).await;
    let before = owner.campaign_summary(campaign()).await.unwrap();
    owner
        .mutate_strategy_instance(
            deadline(),
            account(),
            StrategyMutationCommand {
                operation_id: "register_beta_001".into(),
                request_hash: "f".repeat(64),
                action: "create".into(),
                instance: crate::StrategyInstance {
                    instance_id: "beta".into(),
                    definition_id: "close_momentum".into(),
                    definition_version: "1".into(),
                    parameters: "{}".into(),
                    enabled: false,
                    policy_revision: 1,
                    budget: Decimal::ONE,
                    last_decision_key: None,
                },
                expected_revision: None,
                confirmed_configuration_digest: None,
                restore_revision: None,
                time: now(),
            },
        )
        .await
        .unwrap();
    let policy = NativeCampaignPolicy {
        campaign_id: campaign(),
        policy_revision: 2,
        generation: 1,
        global_limit_usdt: "10".into(),
        loss_limit_usd: "10".into(),
        entry_limit_usd: "20".into(),
        accounts: vec![NativeCampaignAccountPolicy {
            account_key: account(),
            paused: false,
            limit_usdt: "10".into(),
            order_limit_usdt: "2".into(),
            entry_limit_usd: "20".into(),
            strategies: ["alpha", "beta", "manual"]
                .into_iter()
                .map(|strategy| NativeCampaignStrategyPolicy {
                    strategy_id: strategy.into(),
                    limit_usdt: "10".into(),
                })
                .collect(),
        }],
    };
    let applied = owner
        .apply_campaign_policy(deadline(), policy)
        .await
        .unwrap();
    assert_eq!(applied.policy_revision, 2);
    assert_eq!(applied.book_sequence, sequence);
    assert_durable(&owner, &receipt, false).await;
    let after = owner.campaign_summary(campaign()).await.unwrap();
    assert_eq!(before.campaign_started_at_ms, after.campaign_started_at_ms);
    assert_eq!(
        serde_json::to_value(&before.opening).unwrap(),
        serde_json::to_value(&after.opening).unwrap()
    );
    let reserves: Vec<(String, String)> = owner
        .submit(|db| {
            let mut query = db.prepare(
                "SELECT strategy_id,reserved_usdt FROM risk_strategy_occupied
                 ORDER BY strategy_id",
            )?;
            Ok(query
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(
        reserves,
        vec![
            ("alpha".into(), "0".into()),
            ("beta".into(), "0".into()),
            ("manual".into(), "0.1".into()),
        ]
    );
    close(owner).await;
    let owner = UnifiedFinanceHandle::open_native(root.clone(), INSTALLATION.into())
        .await
        .unwrap();
    assert_durable(&owner, &receipt, false).await;
    cleanup(root, owner).await;
}

#[tokio::test]
async fn risk_book_contract_fresh_owner_begin_post_commit_lost_reply_no_second_claim_or_send() {
    let (root, owner, request) = setup().await;
    let reported = reserve_census(&request);
    let (receipt, sequence) = held(
        owner
            .reserve_reported(
                std::time::Instant::now() + std::time::Duration::from_secs(10),
                campaign(),
                request,
                reported,
            )
            .await
            .unwrap(),
    );
    let post = post(&owner, sequence, Instant::now()).await;
    let original = post.clone();
    let (committed_tx, committed_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let sends = AtomicUsize::new(0);
    let mut caller = Box::pin(owner.submit(move |db| {
        // This is the complete production BeginPost operation, including
        // live authority, original sources, COMMIT and capability creation.
        let decision = super::native_admission::begin_post_reported_on_connection(
            db,
            &mut super::owner::WritePhases::default(),
            INSTALLATION.into(),
            campaign(),
            original,
        )?;
        let NativePostDecision::Authorized {
            ref claim,
            book_sequence,
            ..
        } = decision
        else {
            panic!("first post denied");
        };
        assert!(claim.matches(INSTALLATION, &account(), INTENT, &"e".repeat(64)));
        committed_tx.send(book_sequence).unwrap();
        release_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| StoreError::Invalid("TEST_POST_REPLY_BARRIER_TIMEOUT"))?;
        Ok(decision)
    }));
    enqueue(caller.as_mut());
    let posted_sequence = committed_rx.await.unwrap();
    assert!(posted_sequence > sequence);
    drop(caller);
    release_tx.send(()).unwrap();
    assert_durable(&owner, &receipt, true).await;
    assert_no_second_send(&owner, post.clone(), &sends).await;
    assert_eq!(sends.load(Ordering::SeqCst), 0);
    close(owner).await;
    let owner = UnifiedFinanceHandle::open_native(root.clone(), INSTALLATION.into())
        .await
        .unwrap();
    assert_durable(&owner, &receipt, true).await;
    assert_no_second_send(&owner, post, &sends).await;
    assert_eq!(sends.load(Ordering::SeqCst), 0);
    assert_durable(&owner, &receipt, true).await;
    cleanup(root, owner).await;
}

#[tokio::test]
async fn risk_book_contract_cash_native_prepare_reserve_release() {
    cash_native_lifecycle(false).await;
}

#[tokio::test]
async fn risk_book_contract_cash_native_once_post_and_readback() {
    cash_native_lifecycle(true).await;
}

async fn cash_native_lifecycle(post_order: bool) {
    use crate::account_worker::{AdmissionIntentId, AdmissionRunId, NativeCashReserveRequest};
    use crate::risk::{CashSpotBuyInput, CashSpotBuyPlan, CashSpotOrderType, SpotBuyFeeCurrency};
    use crate::{CashSpotIntentPlan, CashSpotPlanSources, TradeIntentReadback};

    let (root, owner, _) = setup_before_reserve_attempt().await;
    let definition = owner
        .ensure_manual_instance(deadline(), account())
        .await
        .unwrap();
    let at = now();
    let current = CashSpotBuyInput {
        quote_budget: Decimal::from(10),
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
    let sources = CashSpotPlanSources {
        reference_generation: "cash_reference".into(),
        fee_generation: "cash_fee".into(),
        reference_received_at_ms: at,
        quote_received_at_ms: at,
        quote_exchange_at_ms: at,
        funds_received_at_ms: at,
        fee_received_at_ms: at,
        fee_exchange_at_ms: at,
        observed_at_ms: at,
    };
    let mut intent = NewIntent {
        intent_id: "native_cash_reserve_001".into(),
        idempotency_key: "native_cash_command_001".into(),
        request_hash: "b".repeat(64),
        client_order_id: "nativecashreserve001".into(),
        deadline: at + 30_000,
        plan_hash: String::new(),
        policy_revision: 1,
        risk_increase: true,
        instrument_id: "BTC-USDT".into(),
        plan: CashSpotIntentPlan::manual_buy(
            CashSpotBuyPlan::calculate("BTC-USDT", CashSpotOrderType::Fok, &current).unwrap(),
            definition,
            Decimal::from(95),
            20,
            Decimal::from(10),
            sources.clone(),
        )
        .unwrap(),
    };
    intent.plan_hash = intent.cash_plan_hash(INSTALLATION, &account()).unwrap();
    let prepared = owner
        .prepare_cash_spot_admission(
            deadline(),
            account(),
            Decision {
                decision_id: "native_cash_decision_001".into(),
                instance_id: None,
                decision_at: at,
                input_digest: "b".repeat(64),
                policy_revision: 1,
                code_version: "a".repeat(40),
            },
            intent,
        )
        .await
        .unwrap();
    assert_eq!(prepared.state, IntentState::Prepared);
    let at_nav = now();
    nav(&owner, at_nav).await;
    let mut reported = census(now());
    reported.read_floor_ms = CensusReadFloorMs::new(at_nav).unwrap();
    let request = NativeCashReserveRequest {
        uid: "a".repeat(64),
        run_id: AdmissionRunId::new("cash_run_001".into()).unwrap(),
        intent_id: AdmissionIntentId::new(prepared.intent_id.clone()).unwrap(),
        plan_sha256: prepared.plan_hash.clone(),
        policy_revision: 1,
        native_incarnation: "f".repeat(32),
        current,
        sources,
    };
    let before = owner.campaign_summary(campaign()).await.unwrap();
    let mut invalid = request.clone();
    invalid.sources.fee_generation = "different_fee".into();
    assert!(matches!(
        owner
            .reserve_cash_spot_reported(deadline(), campaign(), invalid, reported.clone())
            .await,
        Err(StoreError::Invalid(
            "SPOT_RESERVE_SOURCE_GENERATION_CHANGED"
        ))
    ));
    assert_eq!(owner.campaign_summary(campaign()).await.unwrap(), before);
    let decision = owner
        .reserve_cash_spot_reported(deadline(), campaign(), request.clone(), reported.clone())
        .await
        .unwrap();
    let NativeReserveDecision::Held {
        receipt,
        book_sequence,
        ..
    } = decision
    else {
        panic!("valid cash reserve denied");
    };
    let held_at = Instant::now();
    assert_eq!(receipt.plan_hash, prepared.plan_hash);
    assert_eq!(receipt.requested_loss_usd, prepared.plan.planned_loss_usd);
    let replay = owner
        .reserve_cash_spot_reported(deadline(), campaign(), request.clone(), reported)
        .await
        .unwrap();
    assert!(matches!(
        replay,
        NativeReserveDecision::Held { receipt: replay, book_sequence: sequence, .. }
            if replay.receipt_hash == receipt.receipt_hash && sequence == book_sequence
    ));
    let read = owner
        .lookup_product_intent(
            account(),
            TradeIntentLookup::IntentId(prepared.intent_id.clone()),
            deadline(),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        read,
        TradeIntentReadback::CashSpot(read) if read.state == IntentState::Reserved
    ));
    if post_order {
        // This is the real joint owner BEGIN_POST transaction. The
        // capability is consumed by a counter, never by an exchange API.
        let mut post = post(&owner, book_sequence, held_at).await;
        post.reservation_key =
            super::AdmissionReservationKey::new(receipt.reservation_key.clone()).unwrap();
        post.plan_sha256 = prepared.plan_hash.clone();
        post.causal.reserve_anchor = receipt.reservation_key;
        let held = owner.campaign_summary(campaign()).await.unwrap();
        assert!(matches!(
            owner
                .begin_post_reported(
                    std::time::Instant::now() + std::time::Duration::from_secs(10),
                    campaign(),
                    post.clone()
                )
                .await,
            Err(StoreError::Invalid("SPOT_POST_HELD_OBSERVATION_REQUIRED"))
        ));
        assert!(matches!(
            owner
                .begin_cash_spot_post_reported(
                    deadline(),
                    campaign(),
                    post.clone(),
                    request.current.clone(),
                    request.sources.clone(),
                )
                .await,
            Err(StoreError::Invalid("SPOT_POST_HELD_SOURCE_UNPROVEN"))
        ));
        let at = post.census.generated_at_ms.raw_millis();
        let fresh = crate::CashSpotPlanSources {
            reference_received_at_ms: at,
            quote_received_at_ms: at,
            quote_exchange_at_ms: at,
            funds_received_at_ms: at,
            fee_received_at_ms: at,
            fee_exchange_at_ms: at,
            observed_at_ms: at,
            ..request.sources.clone()
        };
        let mut insufficient = request.current.clone();
        insufficient.available_quote = Decimal::ZERO;
        assert!(matches!(
            owner
                .begin_cash_spot_post_reported(
                    deadline(),
                    campaign(),
                    post.clone(),
                    insufficient,
                    fresh.clone(),
                )
                .await,
            Err(StoreError::Invalid("SPOT_RESERVE_OWN_FUNDS_INSUFFICIENT"))
        ));
        assert_eq!(owner.campaign_summary(campaign()).await.unwrap(), held);
        let NativePostDecision::Authorized { claim, .. } = owner
            .begin_cash_spot_post_reported(
                deadline(),
                campaign(),
                post.clone(),
                request.current.clone(),
                fresh.clone(),
            )
            .await
            .unwrap()
        else {
            panic!("cash post denied");
        };
        assert!(claim.matches(
            INSTALLATION,
            &account(),
            &prepared.intent_id,
            &prepared.plan_hash
        ));
        let sends = AtomicUsize::new(0);
        claim
            .send(|| async {
                sends.fetch_add(1, Ordering::SeqCst);
            })
            .await;
        assert!(matches!(
            owner
                .begin_cash_spot_post_reported(
                    deadline(),
                    campaign(),
                    post.clone(),
                    request.current,
                    fresh,
                )
                .await,
            Err(StoreError::Invalid("SPOT_POST_HELD_RESERVATION_REQUIRED"))
        ));
        assert_no_second_send(&owner, post, &sends).await;
        assert_eq!(sends.load(Ordering::SeqCst), 1);
        // Original signed-order observation owner: a full recorded fill
        // changes the lifecycle, but cannot settle money or release risk.
        owner
            .record_order_readback(
                deadline(),
                account(),
                prepared.intent_id.clone(),
                "recorded-cash-order".into(),
                IntentState::Filled,
                prepared.plan.purchase.estimate().gross_base,
            )
            .await
            .unwrap();
        let read = owner
            .lookup_product_intent(
                account(),
                TradeIntentLookup::IntentId(prepared.intent_id.clone()),
                deadline(),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            read,
            TradeIntentReadback::CashSpot(read)
                if read.state == IntentState::Filled
                    && read.exchange_order_id.as_deref() == Some("recorded-cash-order")
        ));
        assert!(
            owner
                .reject_and_release_unsent(
                    deadline(),
                    account(),
                    prepared.intent_id,
                    prepared.plan_hash,
                    "TEST_POSTED_MUST_NOT_RELEASE".into(),
                )
                .await
                .is_err()
        );
        cleanup(root, owner).await;
        return;
    }
    owner
        .reject_and_release_unsent(
            deadline(),
            account(),
            prepared.intent_id.clone(),
            prepared.plan_hash,
            "TEST_NO_SEND".into(),
        )
        .await
        .unwrap();
    let after = owner.campaign_summary(campaign()).await.unwrap();
    assert_eq!(after.global_reserved_usdt, before.global_reserved_usdt);
    assert_eq!(after.reserved_entry_usd, before.reserved_entry_usd);
    let intent_id = prepared.intent_id;
    let states = owner
        .submit(move |db| {
            Ok(db.query_row(
                "SELECT i.state,i.begin_post_at,r.state,e.state
                 FROM intents i JOIN risk_receipts r
                   ON i.installation_id=r.installation_id AND i.account_key=r.account_key
                   AND i.intent_id=r.intent_id
                 JOIN risk_entries e ON e.installation_id=r.installation_id
                   AND e.account_key=r.account_key AND e.reservation_key=r.reservation_key
                 WHERE i.intent_id=?1",
                [intent_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )?)
        })
        .await
        .unwrap();
    assert_eq!(
        states,
        (
            "REJECTED".into(),
            None,
            "RELEASED".into(),
            "RELEASED".into()
        )
    );
    cleanup(root, owner).await;
}
