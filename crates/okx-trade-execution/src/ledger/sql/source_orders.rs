//! Source ownership is a scoped durable identity lookup, never a send grant.
use super::super::*;
impl AccountStore {
    pub fn source_order_owner(
        &self,
        client: &str,
        venue: &str,
    ) -> StoreResult<Option<StoredIntent>> {
        Self::source_order_owner_sql(&self.connection, None, client, venue)
    }
    pub(crate) fn source_order_owner_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        client: &str,
        venue: &str,
    ) -> StoreResult<Option<StoredIntent>> {
        match Self::source_product_order_owner_sql(db, scope, client, venue)? {
            Some(TradeIntentReadback::Contract(intent)) => Ok(Some(*intent)),
            Some(TradeIntentReadback::CashSpot(_) | TradeIntentReadback::CashSpotSale(_)) => {
                Err(StoreError::Invalid("SPOT_EXECUTION_LIFECYCLE_NOT_READY"))
            }
            None => Ok(None),
        }
    }

    pub(crate) fn source_product_order_owner_sql(
        db: &Connection,
        scope: Option<(&str, &str)>,
        client: &str,
        venue: &str,
    ) -> StoreResult<Option<TradeIntentReadback>> {
        if let Some((installation, account)) = scope {
            Self::verify_source_account_sql(db, installation, account)?;
        }
        let by_client = if client.is_empty() {
            None
        } else {
            Self::find_product_intent_sql(db, scope, "client_order_id", client)?
        };
        let by_venue = if venue.is_empty() || venue == "0" {
            None
        } else {
            Self::find_product_intent_sql(db, scope, "exchange_order_id", venue)?
        };
        if let (Some(a), Some(b)) = (&by_client, &by_venue)
            && order_identity(a).0 != order_identity(b).0
        {
            return Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"));
        }
        if let Some(known) = &by_client
            && !venue.is_empty()
            && venue != "0"
            && order_identity(known).2.is_some_and(|id| id != venue)
        {
            return Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"));
        }
        if let Some(known) = &by_venue
            && !client.is_empty()
            && order_identity(known).1 != client
        {
            return Err(StoreError::Invalid("SOURCE_ORDER_IDENTITY_CONFLICT"));
        }
        Ok(by_client.or(by_venue))
    }
}

fn order_identity(intent: &TradeIntentReadback) -> (&str, &str, Option<&str>) {
    match intent {
        TradeIntentReadback::Contract(i) => (
            &i.intent_id,
            &i.client_order_id,
            i.exchange_order_id.as_deref(),
        ),
        TradeIntentReadback::CashSpot(i) => (
            &i.intent_id,
            &i.client_order_id,
            i.exchange_order_id.as_deref(),
        ),
        TradeIntentReadback::CashSpotSale(i) => (
            &i.intent_id,
            &i.client_order_id,
            i.exchange_order_id.as_deref(),
        ),
    }
}
