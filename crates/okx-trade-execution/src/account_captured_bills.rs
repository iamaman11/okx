//! Parsed bill facts; classifications and ownership stay with the SQL owner.
use super::*;
#[derive(Debug, Clone)]
pub struct CapturedBill {
    pub bill_id: String,
    pub client_order_id: String,
    pub order_id: String,
    pub instrument_id: String,
    pub trade_id: String,
    pub bill_type: String,
    pub bill_sub_type: String,
    pub currency: String,
    pub time: i64,
    pub fee: Option<Decimal>,
    pub pnl: Option<Decimal>,
    pub balance_change: Option<Decimal>,
    pub futures_source: Option<FuturesBillSource>,
}

/// Exact reported wire fields, without interpreting size, price or side as
/// event-time position evidence. Empty strings retain missing source data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesBillSource {
    pub instrument_type: String,
    pub margin_mode: String,
    pub reported_size: String,
    pub reported_price: String,
    pub reported_pnl: String,
    pub reported_fee: String,
    pub reported_balance_change: String,
    pub reported_position_balance_change: String,
    pub reported_position_balance: String,
    pub reported_balance: String,
}
#[derive(Debug, Clone)]
pub struct CapturedBillPage {
    pub cursor: SourceCursor,
    pub rows: Vec<CapturedBill>,
}
pub fn captured_bill_pnl(sub_type: &str, value: Option<Decimal>) -> StoreResult<Decimal> {
    if matches!(sub_type, "173" | "174") {
        value.ok_or(StoreError::Invalid("FUNDING_AMOUNT_SOURCE_UNAVAILABLE"))
    } else if sub_type == "355" {
        value.ok_or(StoreError::Invalid("SETTLEMENT_PNL_SOURCE_UNAVAILABLE"))
    } else if matches!(sub_type, "112" | "113") {
        value.ok_or(StoreError::Invalid("DELIVERY_PNL_SOURCE_UNAVAILABLE"))
    } else {
        Ok(value.unwrap_or(Decimal::ZERO))
    }
}
pub fn captured_bill_residual_component(
    bill_type: &str,
    pnl: Option<Decimal>,
    fee: Option<Decimal>,
) -> StoreResult<Option<&'static str>> {
    if bill_type == "7" {
        if pnl.unwrap_or(Decimal::ZERO) != Decimal::ZERO
            || fee.unwrap_or(Decimal::ZERO) != Decimal::ZERO
        {
            return Err(StoreError::Invalid("INTEREST_BILL_AMBIGUOUS"));
        }
        Ok(Some("INTEREST"))
    } else if pnl.is_none() && fee.is_none() {
        Ok(Some("UNATTRIBUTED"))
    } else {
        Ok(None)
    }
}
fn lifecycle_bill(bill: &CapturedBill) -> bool {
    matches!(bill.bill_sub_type.as_str(), "355" | "112" | "113")
}

fn exact_optional_decimal(raw: &str) -> StoreResult<Option<Decimal>> {
    if raw.is_empty() {
        return Ok(None);
    }
    Decimal::from_str_exact(raw)
        .map(Some)
        .map_err(|_| StoreError::Invalid("FUTURES_BILL_SOURCE_DECIMAL_INVALID"))
}

impl FuturesBillSource {
    fn verify(&self, bill: &CapturedBill) -> StoreResult<()> {
        let ordinary_trade = bill.bill_type == "2"
            && matches!(bill.bill_sub_type.as_str(), "3" | "4" | "5" | "6");
        if !(lifecycle_bill(bill) || ordinary_trade)
            || self.instrument_type != "FUTURES"
            || bill.instrument_id.is_empty()
            || bill.bill_id.is_empty()
            || (bill.bill_sub_type == "355"
                && !self.margin_mode.is_empty()
                && self.margin_mode != "cross")
        {
            return Err(StoreError::Invalid("FUTURES_BILL_SOURCE_IDENTITY_INVALID"));
        }
        if exact_optional_decimal(&self.reported_pnl)? != bill.pnl
            || exact_optional_decimal(&self.reported_fee)? != bill.fee
            || exact_optional_decimal(&self.reported_balance_change)? != bill.balance_change
        {
            return Err(StoreError::Invalid("FUTURES_BILL_SOURCE_AMOUNT_CONFLICT"));
        }
        Ok(())
    }
}

impl AccountStore {
    /// Native futures source receipt belongs to the SAME command savepoint as
    /// its bill, accounting entries and history cursor. No second commit.
    pub(crate) fn record_futures_bill_sources_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        input: &CapturedBillPage,
    ) -> StoreResult<()> {
        if !input
            .rows
            .iter()
            .any(|b| lifecycle_bill(b) || b.futures_source.is_some())
        {
            return Ok(());
        }
        let native: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='finance_installation' AND type='table')",
            [],
            |r| r.get(0),
        )?;
        if !native {
            // Existing stopped-import fixtures retain their classification
            // witness; they cannot accept or claim v9 lifecycle evidence.
            if input.rows.iter().any(|b| b.futures_source.is_some()) {
                return Err(StoreError::Invalid("FUTURES_BILL_SOURCE_NATIVE_REQUIRED"));
            }
            return Ok(());
        }
        let initialized_at =
            Self::source_capture_state_sql(tx, Some((installation, account)))?.initialized_at;
        for bill in input.rows.iter().filter(|b| b.time >= initialized_at) {
            let Some(source) = bill.futures_source.as_ref() else {
                if lifecycle_bill(bill) {
                    return Err(StoreError::Invalid("FUTURES_BILL_SOURCE_UNAVAILABLE"));
                }
                continue;
            };
            source.verify(bill)?;
            tx.execute(
                "INSERT INTO futures_bill_sources VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                ON CONFLICT(installation_id,account_key,bill_id) DO NOTHING",
                rusqlite::params![installation, account, bill.bill_id, bill.instrument_id,
                    source.instrument_type, source.margin_mode, source.reported_size,
                    source.reported_price, source.reported_pnl, source.reported_fee,
                    source.reported_balance_change, source.reported_position_balance_change,
                    source.reported_position_balance, source.reported_balance],
            )?;
            let exact: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM futures_bill_sources WHERE
                installation_id=?1 AND account_key=?2 AND bill_id=?3 AND instrument_id=?4
                AND instrument_type=?5 AND margin_mode=?6 AND reported_size=?7
                AND reported_price=?8 AND reported_pnl=?9 AND reported_fee=?10
                AND reported_balance_change=?11 AND reported_position_balance_change=?12
                AND reported_position_balance=?13 AND reported_balance=?14)",
                rusqlite::params![
                    installation,
                    account,
                    bill.bill_id,
                    bill.instrument_id,
                    source.instrument_type,
                    source.margin_mode,
                    source.reported_size,
                    source.reported_price,
                    source.reported_pnl,
                    source.reported_fee,
                    source.reported_balance_change,
                    source.reported_position_balance_change,
                    source.reported_position_balance,
                    source.reported_balance
                ],
                |r| r.get(0),
            )?;
            if !exact {
                return Err(StoreError::Invalid(
                    "IMMUTABLE_FUTURES_BILL_SOURCE_CONFLICT",
                ));
            }
        }
        Ok(())
    }

    pub fn ingest_captured_bills(
        &mut self,
        input: &CapturedBillPage,
        fx: &UsdConversionEvidence,
    ) -> StoreResult<()> {
        let page = Self::bind_captured_bills_sql(&self.connection, None, input)?;
        self.ingest_page_with_usd(&page, fx)
    }
    pub(crate) fn bind_captured_bills_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        input: &CapturedBillPage,
    ) -> StoreResult<IngestPage> {
        if input.rows.len() > 100 {
            return Err(StoreError::Invalid("BILL_HISTORY_PAGE_TOO_LARGE"));
        }
        if input.cursor.source != "bills" || input.cursor.stream_partition != "account" {
            return Err(StoreError::Invalid("SOURCE_CAPTURE_CURSOR_MISMATCH"));
        }
        let initialized_at = Self::source_capture_state_sql(db, scope)?.initialized_at;
        let mut page = IngestPage {
            cursor: Some(input.cursor.clone()),
            ..Default::default()
        };
        for b in &input.rows {
            let time = b.time;
            if time < initialized_at {
                continue;
            }
            let key = format!("bill:{}", b.bill_id);
            if !b.order_id.is_empty() && b.order_id != "0" && !b.instrument_id.is_empty() {
                page.bill_order_sources.push(BillOrderSource {
                    bill_id: b.bill_id.clone(),
                    instrument_id: b.instrument_id.clone(),
                    exchange_order_id: b.order_id.clone(),
                    trade_id: b.trade_id.clone(),
                });
            }
            let owner = Self::source_order_owner_sql(db, scope, &b.client_order_id, &b.order_id)?;
            if owner
                .as_ref()
                .is_some_and(|intent| intent.instrument_id != b.instrument_id)
            {
                return Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"));
            }
            let fee = b.fee.unwrap_or(Decimal::ZERO);
            // Exchange settlement is a balance event, not an ordinary order
            // fill. Preserve its original bill kind and explicit PnL. It
            // cannot prove a strategy's position close or cost-basis reset.
            if b.bill_sub_type == "355" {
                if b.bill_type != "34" || b.instrument_id.is_empty() || owner.is_some() {
                    return Err(StoreError::Invalid("SETTLEMENT_BILL_IDENTITY_UNVERIFIED"));
                }
                if fee != Decimal::ZERO {
                    return Err(StoreError::Invalid("SETTLEMENT_FEE_UNEXPECTED"));
                }
            }
            if matches!(b.bill_sub_type.as_str(), "112" | "113")
                && (b.bill_type != "3" || b.instrument_id.is_empty() || owner.is_some())
            {
                return Err(StoreError::Invalid("DELIVERY_BILL_IDENTITY_UNVERIFIED"));
            }
            if fee < Decimal::ZERO
                && let Some(i) = owner.as_ref().filter(|i| i.risk_increase)
                && i.exchange_order_id.as_deref() == Some(b.order_id.as_str())
                && i.instrument_id == b.instrument_id
            {
                if b.currency != "USDT" {
                    return Err(StoreError::Invalid("ENTRY_FEE_CURRENCY_UNPROVEN"));
                }
                page.entry_order_fee_links.push(EntryOrderFeeLink {
                    bill_id: b.bill_id.clone(),
                    intent_id: i.intent_id.clone(),
                    exchange_order_id: b.order_id.clone(),
                    instrument_id: b.instrument_id.clone(),
                    bill_at: time,
                    fee_usdt: fee,
                });
            }
            let instance = owner.map(|i| i.plan.strategy_instance);
            let amount = b.balance_change.unwrap_or(Decimal::ZERO);
            let residual_component = captured_bill_residual_component(&b.bill_type, b.pnl, b.fee)?;
            page.bills.push(Bill {
                bill_id: b.bill_id.clone(),
                kind: format!("{}:{}", b.bill_type, b.bill_sub_type),
                time,
                amount,
                currency: b.currency.clone(),
                economic_event_key: key.clone(),
            });
            let transfer = b.bill_type == "1" && matches!(b.bill_sub_type.as_str(), "11" | "12");
            if transfer {
                if !b.instrument_id.is_empty() || !b.order_id.is_empty() && b.order_id != "0" {
                    return Err(StoreError::Invalid("CASH_FLOW_LINKAGE_INVALID"));
                }
                page.cash_flows.push(CashFlow {
                    event_id: key.clone(),
                    kind: if amount >= Decimal::ZERO {
                        "TRANSFER_IN"
                    } else {
                        "TRANSFER_OUT"
                    }
                    .into(),
                    currency: b.currency.clone(),
                    amount,
                    time,
                    source_ref: key.clone(),
                });
            }
            for (component, value) in [
                ("FEE", b.fee.unwrap_or(Decimal::ZERO)),
                (
                    if matches!(b.bill_sub_type.as_str(), "173" | "174") {
                        "FUNDING"
                    } else {
                        "REALIZED_PNL"
                    },
                    captured_bill_pnl(&b.bill_sub_type, b.pnl)?,
                ),
            ] {
                if value == Decimal::ZERO {
                    continue;
                }
                if component == "FUNDING" {
                    page.funding_events.push(FundingEvent {
                        event_id: b.bill_id.clone(),
                        instrument_id: b.instrument_id.clone(),
                        time,
                        amount: value,
                        currency: b.currency.clone(),
                    });
                    continue;
                }
                page.finance.push(FinanceEntry {
                    entry_id: format!("{key}:{component}"),
                    economic_event_key: key.clone(),
                    component: component.into(),
                    allocation_leg: "account".into(),
                    amount: value,
                    currency: b.currency.clone(),
                    instance_id: instance.clone(),
                    source_ref: key.clone(),
                    time,
                    reverses_entry_id: None,
                });
            }
            if !transfer
                && amount != Decimal::ZERO
                && let Some(component) = residual_component
            {
                page.finance.push(FinanceEntry {
                    entry_id: format!("{key}:unattributed"),
                    economic_event_key: key.clone(),
                    component: component.into(),
                    allocation_leg: "account".into(),
                    amount,
                    currency: b.currency.clone(),
                    instance_id: None,
                    source_ref: key,
                    time,
                    reverses_entry_id: None,
                });
            }
        }
        Ok(page)
    }
}
