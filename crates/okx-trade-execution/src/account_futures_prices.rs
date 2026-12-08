//! Public event prices are source facts, never financial or position authority.
use super::{AccountStore, StoreError, StoreResult};
use rusqlite::OptionalExtension;
use rust_decimal::Decimal;
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuturesEventPriceKind {
    DailySettlement,
    Delivery,
}

impl FuturesEventPriceKind {
    fn wire(self) -> &'static str {
        match self {
            Self::DailySettlement => "DAILY_SETTLEMENT",
            Self::Delivery => "DELIVERY",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuturesSourceRegion {
    Global,
    Eea,
    UsAu,
}

impl FuturesSourceRegion {
    fn wire(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Eea => "eea",
            Self::UsAu => "us_au",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FuturesEventPriceSource {
    pub kind: FuturesEventPriceKind,
    pub region: FuturesSourceRegion,
    pub demo: bool,
    pub instrument_id: String,
    pub event_at_ms: i64,
    pub price: Decimal,
    pub raw_response: Vec<u8>,
    pub http_status: u16,
    pub transport_send_invocations: u64,
    pub response_body_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuturesEventPriceReceipt {
    pub price: Decimal,
    pub raw_sha256: String,
    pub replayed: bool,
}

#[derive(Deserialize)]
struct PriceEnvelope {
    code: String,
    data: Vec<PriceGroup>,
}

#[derive(Deserialize)]
struct PriceGroup {
    ts: String,
    details: Vec<PriceDetail>,
}

#[derive(Deserialize)]
struct PriceDetail {
    #[serde(rename = "instId")]
    settlement_id: Option<String>,
    #[serde(rename = "settlePx")]
    settlement_price: Option<String>,
    #[serde(rename = "insId")]
    delivery_id: Option<String>,
    #[serde(rename = "px")]
    delivery_price: Option<String>,
    #[serde(rename = "type")]
    delivery_kind: Option<String>,
}

impl FuturesEventPriceSource {
    // At the storage trust boundary, compare the selected fact with its
    // original public bytes. This is not a second network client, event
    // discovery, accounting calculation or assertion of account ownership.
    fn verify(&self) -> StoreResult<()> {
        let invalid = StoreError::Invalid("FUTURES_PRICE_SOURCE_INVALID");
        let (family, expiry) = self
            .instrument_id
            .rsplit_once('-')
            .ok_or(StoreError::Invalid("FUTURES_PRICE_INSTRUMENT_UNSUPPORTED"))?;
        let base = family.strip_suffix("-USDT").unwrap_or_default();
        if base.is_empty()
            || !base
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            || expiry.len() != 6
            || !expiry.bytes().all(|b| b.is_ascii_digit())
            || self.event_at_ms <= 0
            || self.price <= Decimal::ZERO
            || !(200..300).contains(&self.http_status)
            || self.transport_send_invocations != 1
            || self.raw_response.is_empty()
            || self.raw_response.len() > 32 * 1024 * 1024
            || self.response_body_bytes != self.raw_response.len() as u64
        {
            return Err(invalid);
        }
        let response: PriceEnvelope = serde_json::from_slice(&self.raw_response)
            .map_err(|_| StoreError::Invalid("FUTURES_PRICE_SOURCE_INVALID"))?;
        if response.code != "0" || response.data.len() > 100 {
            return Err(invalid);
        }
        let mut matched = false;
        for group in response.data {
            let at = group
                .ts
                .parse::<i64>()
                .ok()
                .filter(|at| *at > 0 && *at <= self.event_at_ms)
                .ok_or(StoreError::Invalid("FUTURES_PRICE_SOURCE_INVALID"))?;
            if at != self.event_at_ms {
                continue;
            }
            for detail in group.details {
                let (id, price, valid_kind) = match self.kind {
                    FuturesEventPriceKind::DailySettlement => {
                        (detail.settlement_id, detail.settlement_price, true)
                    }
                    FuturesEventPriceKind::Delivery => (
                        detail.delivery_id,
                        detail.delivery_price,
                        detail.delivery_kind.as_deref() == Some("delivery"),
                    ),
                };
                if id.as_deref() != Some(self.instrument_id.as_str()) {
                    continue;
                }
                if matched
                    || !valid_kind
                    || price
                        .as_deref()
                        .and_then(|p| Decimal::from_str_exact(p).ok())
                        != Some(self.price)
                {
                    return Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_CONFLICT"));
                }
                matched = true;
            }
        }
        if !matched {
            return Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_NOT_FOUND"));
        }
        Ok(())
    }
}

impl AccountStore {
    /// Read the original public fact, bound to this account's environment.
    /// The caller still has to establish the private lifecycle event and
    /// historical position. Never substitute a current or nearest price.
    pub(crate) fn futures_event_price_sql(
        db: &rusqlite::Connection,
        installation: &str,
        account: &str,
        region: FuturesSourceRegion,
        instrument: &str,
        kind: FuturesEventPriceKind,
        event_at_ms: i64,
    ) -> StoreResult<FuturesEventPriceReceipt> {
        Self::verify_source_account_sql(db, installation, account)?;
        let demo = match account.split(':').nth(1) {
            Some("real") => false,
            Some("demo") => true,
            _ => return Err(StoreError::Invalid("ACCOUNT_IDENTITY_MISMATCH")),
        };
        let (price, digest, raw, status): (String, String, Vec<u8>, u16) = db
            .query_row(
                "SELECT price,raw_sha256,raw_response,http_status
                 FROM futures_event_prices
                 WHERE installation_id=?1 AND region=?2 AND demo=?3 AND instrument_id=?4
                 AND kind=?5 AND event_at_ms=?6",
                rusqlite::params![
                    installation,
                    region.wire(),
                    i64::from(demo),
                    instrument,
                    kind.wire(),
                    event_at_ms
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or(StoreError::Invalid("FUTURES_PRICE_SOURCE_NOT_FOUND"))?;
        if format!("{:x}", Sha256::digest(&raw)) != digest {
            return Err(StoreError::Invalid("FUTURES_PRICE_SOURCE_DIGEST_CONFLICT"));
        }
        let price = Decimal::from_str_exact(&price)
            .map_err(|_| StoreError::Invalid("FUTURES_PRICE_SOURCE_INVALID"))?;
        let source = FuturesEventPriceSource {
            kind,
            region,
            demo,
            instrument_id: instrument.into(),
            event_at_ms,
            price,
            http_status: status,
            transport_send_invocations: 1,
            response_body_bytes: raw.len() as u64,
            raw_response: raw,
        };
        source.verify()?;
        Ok(FuturesEventPriceReceipt {
            price: price.normalize(),
            raw_sha256: digest,
            replayed: true,
        })
    }

    pub(crate) fn record_futures_event_price_sql(
        tx: &rusqlite::Transaction<'_>,
        installation: &str,
        account: &str,
        source: &FuturesEventPriceSource,
    ) -> StoreResult<FuturesEventPriceReceipt> {
        let native: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='finance_installation' AND type='table')
             AND (SELECT user_version FROM pragma_user_version)=?1",
            [super::CURRENT_SCHEMA_VERSION],
            |r| r.get(0),
        )?;
        if !native {
            return Err(StoreError::Invalid("FUTURES_PRICE_NATIVE_REQUIRED"));
        }
        Self::verify_source_account_sql(tx, installation, account)?;
        source.verify()?;
        let region = source.region.wire();
        let kind = source.kind.wire();
        let demo = i64::from(source.demo);
        let price = source.price.normalize().to_string();
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT price,raw_sha256 FROM futures_event_prices
             WHERE installation_id=?1 AND region=?2 AND demo=?3 AND instrument_id=?4
             AND kind=?5 AND event_at_ms=?6",
                rusqlite::params![
                    installation,
                    region,
                    demo,
                    source.instrument_id,
                    kind,
                    source.event_at_ms
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((original_price, raw_sha256)) = existing {
            if original_price != price {
                return Err(StoreError::Invalid(
                    "IMMUTABLE_FUTURES_EVENT_PRICE_CONFLICT",
                ));
            }
            // A later history page may contain different surrounding rows.
            // Retain the original bytes/digest when the exact fact agrees.
            return Ok(FuturesEventPriceReceipt {
                price: source.price.normalize(),
                raw_sha256,
                replayed: true,
            });
        }
        let raw_sha256 = format!("{:x}", Sha256::digest(&source.raw_response));
        tx.execute(
            "INSERT INTO futures_event_prices VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            rusqlite::params![
                installation,
                region,
                demo,
                source.instrument_id,
                kind,
                source.event_at_ms,
                price,
                raw_sha256,
                source.raw_response,
                source.http_status
            ],
        )?;
        Ok(FuturesEventPriceReceipt {
            price: source.price.normalize(),
            raw_sha256,
            replayed: false,
        })
    }
}
