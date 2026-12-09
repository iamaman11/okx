//! Typed trading reads on the one installation SQL FIFO; no mutation capability.
use super::UnifiedFinanceHandle;
use crate::{
    AccountStore, StoreResult, StoredIntent, StoredLot, TradeIntentLookup, TradeIntentReadback,
};
use std::time::Instant;

impl UnifiedFinanceHandle {
    /// Bounded recovery scan on the original account-scoped SQL snapshot.
    pub async fn reconcilable_intents_page(
        &self,
        account: String,
        limit: usize,
        offset: usize,
        deadline: Instant,
    ) -> StoreResult<Vec<StoredIntent>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let intents = AccountStore::reconcilable_intents_page_sql(
                &tx,
                Some((&installation, &account)),
                limit,
                offset,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit()?;
            Ok(intents)
        })
        .await
    }

    /// Product-aware scheduling through the same bounded SQL query.
    pub async fn recovery_candidates(
        &self,
        account: String,
        limit: usize,
        offset: usize,
        deadline: Instant,
    ) -> StoreResult<Vec<crate::RecoveryCandidate>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let candidates = AccountStore::recovery_candidates_sql(
                &tx,
                (&installation, &account),
                limit,
                offset,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit()?;
            Ok(candidates)
        })
        .await
    }

    pub async fn lookup_intent(
        &self,
        account: String,
        lookup: TradeIntentLookup,
        deadline: Instant,
    ) -> StoreResult<Option<StoredIntent>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let intent = AccountStore::lookup_trade_intent_sql(
                &tx,
                Some((&installation, &account)),
                &lookup,
            )?;
            tx.commit()?;
            Ok(intent)
        })
        .await
    }

    /// One product-aware read through the original account SQL FIFO.
    pub async fn lookup_product_intent(
        &self,
        account: String,
        lookup: TradeIntentLookup,
        deadline: Instant,
    ) -> StoreResult<Option<TradeIntentReadback>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let intent =
                AccountStore::lookup_product_intent_sql(&tx, (&installation, &account), &lookup)?;
            tx.commit()?;
            Ok(intent)
        })
        .await
    }

    pub async fn active_lots(
        &self,
        account: String,
        instrument: String,
        deadline: Instant,
    ) -> StoreResult<Vec<StoredLot>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let lots =
                AccountStore::active_lots_sql(&tx, Some((&installation, &account)), &instrument)?;
            tx.commit()?;
            Ok(lots)
        })
        .await
    }

    /// Read one source-bound fill, not a complete history or an admission grant.
    pub async fn futures_history_fill(
        &self,
        account: String,
        fill_id: String,
        deadline: Instant,
    ) -> StoreResult<crate::finance::FuturesHistoricalFill> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let fill = AccountStore::bind_futures_history_fill_sql(
                &tx,
                &installation,
                &account,
                &fill_id,
            )?;
            tx.commit()?;
            Ok(fill)
        })
        .await
    }

    /// Compute the existing E6 arithmetic over the locally covered opening
    /// history. This candidate is NOT a reconciled position or trading grant.
    pub async fn futures_basis_candidate(
        &self,
        account: String,
        instrument: String,
        side: crate::finance::FuturesPositionSide,
        event_at_ms: i64,
        deadline: Instant,
    ) -> StoreResult<crate::finance::FuturesBasisReplay> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let history = AccountStore::futures_basis_history_candidate_sql(
                &tx,
                &installation,
                &account,
                &instrument,
                side,
                event_at_ms,
            )?;
            let result = crate::finance::replay_linear_futures_basis(&history)?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    /// Read one independently retained public event-price fact.
    pub async fn futures_event_price(
        &self,
        account: String,
        region: crate::FuturesSourceRegion,
        instrument: String,
        kind: crate::FuturesEventPriceKind,
        event_at_ms: i64,
        deadline: Instant,
    ) -> StoreResult<crate::FuturesEventPriceReceipt> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let receipt = AccountStore::futures_event_price_sql(
                &tx,
                &installation,
                &account,
                region,
                &instrument,
                kind,
                event_at_ms,
            )?;
            tx.commit()?;
            Ok(receipt)
        })
        .await
    }

    /// Read a lifecycle calculation candidate. No ledger or position mutation.
    pub async fn futures_lifecycle_candidate(
        &self,
        account: String,
        region: crate::FuturesSourceRegion,
        bill_id: String,
        side: crate::finance::FuturesPositionSide,
        event_at_ms: i64,
        deadline: Instant,
    ) -> StoreResult<crate::FuturesLifecycleCandidate> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = AccountStore::futures_lifecycle_candidate_sql(
                &tx,
                &installation,
                &account,
                region,
                &bill_id,
                side,
                event_at_ms,
            )?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    /// Locate a terminal contract in the original pending fill/bill history.
    pub async fn pending_futures_delivery(
        &self,
        account: String,
        deadline: Instant,
    ) -> StoreResult<Option<crate::FuturesDeliverySource>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result =
                AccountStore::pending_futures_delivery_sql(&tx, (&installation, &account))?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    /// Replay successive lifecycle events from the original account opening.
    /// No externally supplied reset anchor and no financial writes.
    pub async fn futures_lifecycle_sequence_candidate(
        &self,
        account: String,
        region: crate::FuturesSourceRegion,
        side: crate::finance::FuturesPositionSide,
        events: Vec<crate::FuturesLifecycleAddress>,
        deadline: Instant,
    ) -> StoreResult<crate::FuturesLifecycleBatch> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = AccountStore::futures_lifecycle_sequence_sql(
                &tx,
                (&installation, &account),
                region,
                side,
                &events,
            )?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }
}
