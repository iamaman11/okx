//! Parsed venue fill facts. Ownership and fee identity are bound by the SQL owner.
use super::*;
#[derive(Debug, Clone)]
pub struct CapturedFill {
    pub fill: Fill,
    pub client_order_id: String,
    pub bill_id: String,
    pub instrument_type: String,
    pub sub_type: String,
    pub position_side: String,
    pub futures_source: Option<FuturesFillSource>,
}

/// Reported wire fields retained without inferring a position, PnL currency
/// or causal order from a posting timestamp. Empty strings remain unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesFillSource {
    pub reported_fill_pnl: String,
    pub reported_fill_time_ms: String,
    pub reported_timestamp_ms: String,
}

#[derive(Debug, Clone)]
pub struct CapturedFillPage {
    pub partition: String,
    pub cursor: SourceCursor,
    pub rows: Vec<CapturedFill>,
}
impl AccountStore {
    /// Retain the source identity and original fields only after the original
    /// page has succeeded. The outer command savepoint rolls back both the
    /// history page and this receipt on any immutable conflict.
    pub(crate) fn record_futures_fill_sources_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        input: &CapturedFillPage,
    ) -> StoreResult<()> {
        if input.partition != "FUTURES" {
            if input.rows.iter().any(|row| row.futures_source.is_some()) {
                return Err(StoreError::Invalid("FUTURES_FILL_SOURCE_PRODUCT_CONFLICT"));
            }
            return Ok(());
        }
        let native: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='finance_installation' AND type='table')",
            [],
            |r| r.get(0),
        )?;
        if !native {
            if input.rows.iter().any(|row| row.futures_source.is_some()) {
                return Err(StoreError::Invalid("FUTURES_FILL_SOURCE_NATIVE_REQUIRED"));
            }
            return Ok(());
        }
        let initialized_at =
            Self::source_capture_state_sql(tx, Some((installation, account)))?.initialized_at;
        for row in input
            .rows
            .iter()
            .filter(|row| row.fill.time >= initialized_at)
        {
            let source = row
                .futures_source
                .as_ref()
                .ok_or(StoreError::Invalid("FUTURES_FILL_SOURCE_UNAVAILABLE"))?;
            let time = if source.reported_fill_time_ms.is_empty() {
                &source.reported_timestamp_ms
            } else {
                &source.reported_fill_time_ms
            };
            if row.instrument_type != "FUTURES"
                || row.fill.fill_id.is_empty()
                || row.fill.instrument_id.is_empty()
                || row.fill.trade_id.is_empty()
                || row.fill.exchange_order_id.is_empty()
                || time.parse::<i64>().ok() != Some(row.fill.time)
                || row.fill.time <= 0
            {
                return Err(StoreError::Invalid("FUTURES_FILL_SOURCE_IDENTITY_INVALID"));
            }
            if !source.reported_fill_pnl.is_empty()
                && Decimal::from_str_exact(&source.reported_fill_pnl).is_err()
            {
                return Err(StoreError::Invalid("FUTURES_FILL_SOURCE_PNL_INVALID"));
            }
            let values = rusqlite::params![
                installation,
                account,
                row.fill.fill_id,
                row.bill_id,
                row.client_order_id,
                row.instrument_type,
                row.sub_type,
                row.position_side,
                source.reported_fill_pnl,
                source.reported_fill_time_ms,
                source.reported_timestamp_ms,
            ];
            tx.execute(
                "INSERT INTO futures_fill_sources VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                ON CONFLICT(installation_id,account_key,fill_id) DO NOTHING",
                values,
            )?;
            let exact: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM futures_fill_sources WHERE
                installation_id=?1 AND account_key=?2 AND fill_id=?3 AND bill_id=?4
                AND client_order_id=?5 AND instrument_type=?6 AND sub_type=?7
                AND position_side=?8 AND reported_fill_pnl=?9
                AND reported_fill_time_ms=?10 AND reported_timestamp_ms=?11)",
                values,
                |r| r.get(0),
            )?;
            if !exact {
                return Err(StoreError::Invalid(
                    "IMMUTABLE_FUTURES_FILL_SOURCE_CONFLICT",
                ));
            }
        }
        Ok(())
    }

    pub fn ingest_captured_fills(
        &mut self,
        input: &CapturedFillPage,
        fx: &UsdConversionEvidence,
    ) -> StoreResult<()> {
        let page = Self::bind_captured_fills_sql(&self.connection, None, input)?;
        self.ingest_page_with_usd(&page, fx)
    }
    pub(crate) fn bind_captured_fills_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        input: &CapturedFillPage,
    ) -> StoreResult<IngestPage> {
        if input.rows.len() > 100 {
            return Err(StoreError::Invalid("FILL_HISTORY_PAGE_TOO_LARGE"));
        }
        if !matches!(
            input.partition.as_str(),
            "SPOT" | "MARGIN" | "SWAP" | "FUTURES" | "OPTION"
        ) {
            return Err(StoreError::Invalid("FILL_HISTORY_PARTITION_INVALID"));
        }
        if input.cursor.source != "fills" || input.cursor.stream_partition != input.partition {
            return Err(StoreError::Invalid("SOURCE_CAPTURE_CURSOR_MISMATCH"));
        }
        // A completed cursor certifies the requested product partition, not
        // merely the size of the returned page. Reject the whole mixed page
        // before any ownership, fee or watermark mutation.
        if input
            .rows
            .iter()
            .any(|row| row.instrument_type != input.partition)
        {
            return Err(StoreError::Invalid("FILL_HISTORY_SOURCE_TYPE_MISMATCH"));
        }
        let initialized_at = Self::source_capture_state_sql(db, scope)?.initialized_at;
        let mut page = IngestPage {
            cursor: Some(input.cursor.clone()),
            ..Default::default()
        };
        for row in &input.rows {
            let fill = &row.fill;
            if fill.time < initialized_at {
                continue;
            }
            if fill.intent_id.is_some() {
                return Err(StoreError::Invalid("CAPTURE_FILL_OWNER_MUST_BE_RESOLVED"));
            }
            if fill.currency.is_empty() {
                return Err(StoreError::Invalid("FILL_FEE_CURRENCY_UNAVAILABLE"));
            }
            let id = format!(
                "{}:{}:{}",
                fill.instrument_id, fill.trade_id, fill.exchange_order_id
            );
            if fill.fill_id != id {
                return Err(StoreError::Invalid("CAPTURE_FILL_IDENTITY_INVALID"));
            }
            let owner = Self::source_order_owner_sql(
                db,
                scope,
                &row.client_order_id,
                &fill.exchange_order_id,
            )?;
            if owner
                .as_ref()
                .is_some_and(|intent| intent.instrument_id != fill.instrument_id)
            {
                return Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"));
            }
            let key = if row.bill_id.is_empty() {
                format!("fill:{id}")
            } else {
                format!("bill:{}", row.bill_id)
            };
            // Without a bill identity the derivatives fill fee cannot be
            // deduplicated against the later account bill. Preserve the fill,
            // but let the bill supply the monetary event.
            if fill.fee != Decimal::ZERO
                && !(matches!(input.partition.as_str(), "SWAP" | "FUTURES")
                    && row.bill_id.is_empty())
            {
                page.finance.push(FinanceEntry {
                    entry_id: format!("{key}:fee"),
                    economic_event_key: key,
                    component: "FEE".into(),
                    allocation_leg: "account".into(),
                    amount: fill.fee,
                    currency: fill.currency.clone(),
                    instance_id: owner.as_ref().map(|i| i.plan.strategy_instance.clone()),
                    source_ref: format!("fill:{id}"),
                    time: fill.time,
                    reverses_entry_id: None,
                });
            }
            if input.partition == "SWAP" {
                let direction = swap_fill_direction(&row.sub_type, &fill.side, &row.position_side)?;
                page.swap_fill_sources.push(SwapFillSource {
                    fill_id: id,
                    bill_id: row.bill_id.clone(),
                    sub_type: row.sub_type.clone(),
                    position_side: row.position_side.clone(),
                    direction: direction.into(),
                });
            }
            let mut bound = fill.clone();
            bound.intent_id = owner.map(|i| i.intent_id);
            page.fills.push(bound);
        }
        Ok(page)
    }
}
