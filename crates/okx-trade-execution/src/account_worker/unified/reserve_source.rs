//! Original immutable reserve source in one scoped read snapshot.
use super::UnifiedFinanceHandle;
use crate::{AccountReserveSource, AccountStore, StoreResult};
impl UnifiedFinanceHandle {
    /// One scoped SQL read under the original owner FIFO. It never writes
    /// a reservation. The owner supplies the read clock, not the caller.
    pub async fn cash_spot_peer_debits(
        &self,
        account: String,
        quote_currency: String,
        balance_observed_at_ms: i64,
        deadline: std::time::Instant,
    ) -> StoreResult<crate::CashSpotPeerDebits> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = AccountStore::cash_spot_peer_debits_sql(
                &tx,
                (&installation, &account),
                &quote_currency,
                balance_observed_at_ms,
                super::opening_ingress::owner_now_ms()?,
                None,
            )?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    pub async fn reserve_source(
        &self,
        account: String,
        intent: String,
        deadline: std::time::Instant,
    ) -> StoreResult<AccountReserveSource> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let source =
                AccountStore::reserve_source_sql(&tx, Some((&installation, &account)), &intent)?;
            tx.commit()?;
            Ok(source)
        })
        .await
    }
}
