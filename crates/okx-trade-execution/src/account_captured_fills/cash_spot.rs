//! SPOT receipt binding in the original financial SQL transaction.
use super::*;

/// The original native SPOT source label and bill/client linkage. The
/// receipt binds immutable raw fill values; no second money owner or lot.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct CashSpotSourceReceipt {
    instrument_id: String,
    trade_id: String,
    order_id: String,
    fill_id: String,
    source_at: i64,
    side: String,
    quantity: String,
    price: String,
    fee: String,
    fee_currency: String,
    bill_id: String,
    client_order_id: String,
    sub_type: String,
    position_side: String,
}

impl CashSpotSourceReceipt {
    fn from_captured(row: &CapturedFill) -> StoreResult<Self> {
        let fill = &row.fill;
        if row.instrument_type != "SPOT"
            || !matches!(row.position_side.as_str(), "" | "net")
            || fill.time <= 0
            || fill.trade_id.is_empty()
            || fill.exchange_order_id.is_empty()
        {
            return Err(StoreError::Invalid("SPOT_FILL_SOURCE_INVALID"));
        }
        crate::finance::cash_spot_fill_effect(fill)?;
        Ok(Self {
            instrument_id: fill.instrument_id.clone(),
            trade_id: fill.trade_id.clone(),
            order_id: fill.exchange_order_id.clone(),
            fill_id: fill.fill_id.clone(),
            source_at: fill.time,
            side: fill.side.clone(),
            quantity: fill.qty.normalize().to_string(),
            price: fill.price.normalize().to_string(),
            fee: fill.fee.normalize().to_string(),
            fee_currency: fill.currency.clone(),
            bill_id: row.bill_id.clone(),
            client_order_id: row.client_order_id.clone(),
            sub_type: row.sub_type.clone(),
            position_side: row.position_side.clone(),
        })
    }

    fn verify_fill(&self, fill: &Fill) -> StoreResult<()> {
        if self.instrument_id != fill.instrument_id
            || self.trade_id != fill.trade_id
            || self.order_id != fill.exchange_order_id
            || self.fill_id != fill.fill_id
            || self.source_at != fill.time
            || self.side != fill.side
            || self.quantity != fill.qty.normalize().to_string()
            || self.price != fill.price.normalize().to_string()
            || self.fee != fill.fee.normalize().to_string()
            || self.fee_currency != fill.currency
            || !matches!(self.position_side.as_str(), "" | "net")
        {
            return Err(StoreError::Invalid("SPOT_FILL_SOURCE_CONFLICT"));
        }
        crate::finance::cash_spot_fill_effect(fill)?;
        Ok(())
    }

    fn encode(&self) -> StoreResult<(String, String)> {
        use sha2::{Digest, Sha256};
        let body = serde_json::to_string(self)
            .map_err(|_| StoreError::Invalid("SPOT_FILL_SOURCE_ENCODING"))?;
        let digest = format!("{:x}", Sha256::digest(body.as_bytes()));
        Ok((body, digest))
    }
}

pub(super) fn validate_source(row: &CapturedFill) -> StoreResult<()> {
    CashSpotSourceReceipt::from_captured(row).map(|_| ())
}

impl AccountStore {
    /// Persist the native source receipt using the existing scoped operation
    /// receipt store, in the same savepoint as the raw fill and fee page.
    pub(crate) fn record_spot_fill_sources_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        input: &CapturedFillPage,
        recorded_at: i64,
    ) -> StoreResult<()> {
        if input.partition != "SPOT" {
            return Ok(());
        }
        let scope = Some((installation, account));
        let initialized_at = Self::source_capture_state_sql(tx, scope)?.initialized_at;
        for row in input
            .rows
            .iter()
            .filter(|row| row.fill.time >= initialized_at)
        {
            let source = CashSpotSourceReceipt::from_captured(row)?;
            let (body, digest) = source.encode()?;
            let key = format!("spot-fill-source:{}", source.fill_id);
            tx.execute(
                "INSERT INTO operation_receipts
                 (installation_id,account_key,operation_id,kind,request_hash,result_ref,committed_at)
                 VALUES(?1,?2,?3,'SPOT_FILL_SOURCE',?4,?5,?6)
                 ON CONFLICT(installation_id,account_key,operation_id) DO NOTHING",
                params![installation, account, key, digest, body, recorded_at],
            )?;
            let receipt = Self::operation_sql(tx, scope, &key)?
                .ok_or(StoreError::Invalid("SPOT_FILL_SOURCE_MISSING"))?;
            if receipt.kind != "SPOT_FILL_SOURCE"
                || receipt.request_hash != digest
                || receipt.result_ref != body
                || receipt.committed_at <= 0
            {
                return Err(StoreError::Invalid("IMMUTABLE_SPOT_FILL_SOURCE_CONFLICT"));
            }
        }
        Ok(())
    }

    /// Recheck native product evidence against the actual immutable fill.
    /// A symbol alone must not select cash semantics (MARGIN shares pairs).
    pub(crate) fn verified_spot_fill_source_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        fill: &Fill,
    ) -> StoreResult<bool> {
        let key = format!("spot-fill-source:{}", fill.fill_id);
        let Some(receipt) = Self::operation_sql(db, scope, &key)? else {
            return Ok(false);
        };
        let source: CashSpotSourceReceipt = serde_json::from_str(&receipt.result_ref)
            .map_err(|_| StoreError::Invalid("SPOT_FILL_SOURCE_CORRUPT"))?;
        let (body, digest) = source.encode()?;
        if receipt.kind != "SPOT_FILL_SOURCE"
            || receipt.request_hash != digest
            || receipt.result_ref != body
            || receipt.committed_at <= 0
        {
            return Err(StoreError::Invalid("SPOT_FILL_SOURCE_CORRUPT"));
        }
        source.verify_fill(fill)?;
        Ok(true)
    }
}
