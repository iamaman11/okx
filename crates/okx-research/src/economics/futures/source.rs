//! Immutable dated-contract evidence, not a network or trading authority.
//! Reparse the original OKX bodies on every verification. A content address
//! proves byte identity, not historical publication time or venue authenticity.
//! The caller owns authenticated capture transport and capture timestamps.
use super::{DatedLinearContract, DatedLinearReference, SettlementObservation};
use crate::{ArtifactId, ResearchArtifactStore};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

const RAW_LIMIT: usize = 128 * 1024;
const EVIDENCE_LIMIT: u64 = 4 * RAW_LIMIT as u64 + 8192;
const REFERENCE_SCHEMA: &str = "okx.research.dated-reference-capture/v1";
const DELIVERY_SCHEMA: &str = "okx.research.dated-delivery-capture/v1";

#[derive(Deserialize)]
struct Envelope<T> {
    code: String,
    data: Vec<T>,
}

fn decode<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Result<Vec<T>, String> {
    if raw.is_empty() || raw.len() > RAW_LIMIT {
        return Err("FUTURES_CAPTURE_SIZE_INVALID".into());
    }
    let body: Envelope<T> =
        serde_json::from_slice(raw).map_err(|_| "FUTURES_CAPTURE_BODY_INVALID")?;
    if body.code != "0" || body.data.is_empty() || body.data.len() > 1000 {
        return Err("FUTURES_CAPTURE_RESPONSE_INVALID".into());
    }
    Ok(body.data)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceRow {
    inst_type: String,
    inst_id: String,
    inst_family: String,
    uly: String,
    rule_type: String,
    ct_type: String,
    ct_val: String,
    ct_mult: String,
    ct_val_ccy: String,
    settle_ccy: String,
    list_time: String,
    exp_time: String,
    lot_sz: String,
}

fn positive_decimal(value: &str) -> Result<Decimal, String> {
    let decimal = Decimal::from_str(value).map_err(|_| "FUTURES_CAPTURE_DECIMAL_INVALID")?;
    if decimal <= Decimal::ZERO {
        return Err("FUTURES_CAPTURE_DECIMAL_INVALID".into());
    }
    Ok(decimal)
}

fn timestamp(value: &str) -> Result<u64, String> {
    let result = value
        .parse::<u64>()
        .map_err(|_| "FUTURES_CAPTURE_TIME_INVALID")?;
    if result == 0 {
        return Err("FUTURES_CAPTURE_TIME_INVALID".into());
    }
    Ok(result)
}

fn parse_reference(
    instrument: &str,
    raw: &[u8],
    acquired_at_ms: u64,
) -> Result<DatedLinearReference, String> {
    let mut matched = decode::<ReferenceRow>(raw)?
        .into_iter()
        .filter(|row| row.inst_id == instrument);
    let row = matched.next().ok_or("FUTURES_REFERENCE_MISSING")?;
    if matched.next().is_some() || row.inst_type != "FUTURES" {
        return Err("FUTURES_REFERENCE_IDENTITY_INVALID".into());
    }
    let identity = okx_research_domain::dated_identity::DatedIdentity::parse(instrument)
        .ok_or("FUTURES_REFERENCE_IDENTITY_INVALID")?;
    if !identity.matches_reference(&row.inst_family, &row.uly, &row.rule_type) {
        return Err("FUTURES_REFERENCE_FAMILY_OR_RULE_MISMATCH".into());
    }
    // The existing linear arithmetic uses ctVal as the base face value.
    // Do not infer the meaning of a non-unit or absent extra multiplier.
    if positive_decimal(&row.ct_mult)? != Decimal::ONE {
        return Err("FUTURES_CONTRACT_MULTIPLIER_UNSUPPORTED".into());
    }
    let reference = DatedLinearReference {
        instrument: row.inst_id,
        contract_type: row.ct_type,
        contract_value: row.ct_val,
        contract_value_currency: row.ct_val_ccy,
        settle_currency: row.settle_ccy,
        listed_ms: timestamp(&row.list_time)?,
        expiry_ms: timestamp(&row.exp_time)?,
        contract_lot: positive_decimal(&row.lot_sz)?,
    };
    let contract = DatedLinearContract::from_reference(&reference)?;
    // Current-reference evidence must be acquired while the dated instrument
    // is actually listed. It does not certify earlier reference versions.
    contract.validate_execution_time(acquired_at_ms)?;
    Ok(reference)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceCapture {
    schema: String,
    instrument: String,
    acquired_at_ms: u64,
    raw_body: Vec<u8>,
    reference: DatedLinearReference,
}

impl ReferenceCapture {
    pub fn from_response(
        instrument: &str,
        raw_body: Vec<u8>,
        acquired_at_ms: u64,
    ) -> Result<Self, String> {
        let reference = parse_reference(instrument, &raw_body, acquired_at_ms)?;
        Ok(Self {
            schema: REFERENCE_SCHEMA.into(),
            instrument: instrument.into(),
            acquired_at_ms,
            raw_body,
            reference,
        })
    }

    pub fn contract(&self) -> Result<DatedLinearContract, String> {
        if self.schema != REFERENCE_SCHEMA
            || parse_reference(&self.instrument, &self.raw_body, self.acquired_at_ms)?
                != self.reference
        {
            return Err("FUTURES_REFERENCE_CAPTURE_MISMATCH".into());
        }
        DatedLinearContract::from_reference(&self.reference)
    }

    pub fn acquired_at_ms(&self) -> u64 {
        self.acquired_at_ms
    }

    pub fn publish(&self, store: &ResearchArtifactStore) -> Result<ArtifactId, String> {
        self.contract()?;
        let (id, _) = store
            .publish_evidence(self)
            .map_err(|error| error.to_string())?;
        ArtifactId::try_from(id).map_err(|error| error.to_string())
    }

    pub fn read(store: &ResearchArtifactStore, id: &ArtifactId) -> Result<Self, String> {
        let bytes = store
            .read_evidence_bounded(id, EVIDENCE_LIMIT)
            .map_err(|error| error.to_string())?;
        let capture: Self =
            serde_json::from_slice(&bytes).map_err(|_| "FUTURES_REFERENCE_CAPTURE_INVALID")?;
        capture.contract()?;
        Ok(capture)
    }
}

#[derive(Deserialize)]
struct DeliveryGroup {
    ts: String,
    details: Vec<DeliveryRow>,
}

#[derive(Deserialize)]
struct DeliveryRow {
    #[serde(rename = "insId")]
    instrument: String,
    #[serde(rename = "type")]
    kind: String,
    px: String,
}

fn parse_delivery(
    contract: &DatedLinearContract,
    raw: &[u8],
    acquired_at_ms: u64,
) -> Result<Decimal, String> {
    let mut found = None;
    for group in decode::<DeliveryGroup>(raw)? {
        let settlement_ms = timestamp(&group.ts)?;
        for row in group.details {
            if row.instrument != contract.instrument() {
                continue;
            }
            if row.kind != "delivery"
                || settlement_ms != contract.expiry_ms()
                || acquired_at_ms < settlement_ms
                || found.is_some()
            {
                return Err("FUTURES_DELIVERY_IDENTITY_INVALID".into());
            }
            found = Some(positive_decimal(&row.px)?);
        }
    }
    found.ok_or_else(|| "FUTURES_DELIVERY_MISSING".into())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryCapture {
    schema: String,
    reference_capture_artifact: ArtifactId,
    instrument: String,
    settlement_ms: u64,
    acquired_at_ms: u64,
    raw_body: Vec<u8>,
    quote_per_base: Decimal,
}

impl DeliveryCapture {
    pub fn from_response(
        store: &ResearchArtifactStore,
        reference_capture_artifact: ArtifactId,
        raw_body: Vec<u8>,
        acquired_at_ms: u64,
    ) -> Result<Self, String> {
        let reference = ReferenceCapture::read(store, &reference_capture_artifact)?;
        let contract = reference.contract()?;
        let quote_per_base = parse_delivery(&contract, &raw_body, acquired_at_ms)?;
        Ok(Self {
            schema: DELIVERY_SCHEMA.into(),
            reference_capture_artifact,
            instrument: contract.instrument().into(),
            settlement_ms: contract.expiry_ms(),
            acquired_at_ms,
            raw_body,
            quote_per_base,
        })
    }

    pub fn verify(&self, store: &ResearchArtifactStore) -> Result<DatedLinearContract, String> {
        let reference = ReferenceCapture::read(store, &self.reference_capture_artifact)?;
        let contract = reference.contract()?;
        if self.schema != DELIVERY_SCHEMA
            || self.instrument != contract.instrument()
            || self.settlement_ms != contract.expiry_ms()
            || parse_delivery(&contract, &self.raw_body, self.acquired_at_ms)?
                != self.quote_per_base
        {
            return Err("FUTURES_DELIVERY_CAPTURE_MISMATCH".into());
        }
        Ok(contract)
    }

    pub fn reference_capture_artifact(&self) -> &ArtifactId {
        &self.reference_capture_artifact
    }

    pub fn acquired_at_ms(&self) -> u64 {
        self.acquired_at_ms
    }

    /// Retrospective economics only: book the recorded delivery value at its
    /// effective settlement time. This does NOT claim it was known at expiry
    /// and must never be exposed as a causal signal or historical_observed run.
    pub fn counterfactual_settlement(
        &self,
        store: &ResearchArtifactStore,
    ) -> Result<SettlementObservation, String> {
        self.verify(store)?;
        Ok(SettlementObservation {
            instrument: self.instrument.clone(),
            settlement_ms: self.settlement_ms,
            available_at_ms: self.settlement_ms,
            quote_per_base: self.quote_per_base,
        })
    }

    /// The actual capture clock, unlike the retrospective accounting event.
    pub fn captured_observation(
        &self,
        store: &ResearchArtifactStore,
    ) -> Result<SettlementObservation, String> {
        self.verify(store)?;
        Ok(SettlementObservation {
            instrument: self.instrument.clone(),
            settlement_ms: self.settlement_ms,
            available_at_ms: self.acquired_at_ms,
            quote_per_base: self.quote_per_base,
        })
    }

    pub fn publish(&self, store: &ResearchArtifactStore) -> Result<ArtifactId, String> {
        self.verify(store)?;
        let (id, _) = store
            .publish_evidence(self)
            .map_err(|error| error.to_string())?;
        ArtifactId::try_from(id).map_err(|error| error.to_string())
    }

    pub fn read(store: &ResearchArtifactStore, id: &ArtifactId) -> Result<Self, String> {
        let bytes = store
            .read_evidence_bounded(id, EVIDENCE_LIMIT)
            .map_err(|error| error.to_string())?;
        let capture: Self =
            serde_json::from_slice(&bytes).map_err(|_| "FUTURES_DELIVERY_CAPTURE_INVALID")?;
        capture.verify(store)?;
        Ok(capture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const EXPIRY: u64 = 1_806_048_000_000;
    const INSTRUMENT: &str = "BTC-USD_UM-270326";

    fn raw_reference() -> serde_json::Value {
        json!({"code":"0","msg":"","data":[{
            "instType":"FUTURES","instId":INSTRUMENT,"ctType":"linear",
            "instFamily":"BTC-USD_UM","uly":"BTC-USD","ruleType":"normal",
            "ctVal":"0.01","ctMult":"1","ctValCcy":"BTC","settleCcy":"USD",
            "listTime":(EXPIRY-86_400_000).to_string(),"expTime":EXPIRY.to_string(),
            "lotSz":"1"
        }]})
    }

    fn raw_delivery() -> serde_json::Value {
        json!({"code":"0","msg":"","data":[{
            "ts":EXPIRY.to_string(),
            "details":[{"insId":INSTRUMENT,"type":"delivery","px":"125.5"}]
        }]})
    }

    fn bytes(value: &serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    #[test]
    fn captured_reference_and_delivery_are_bound_and_reparsed_from_immutable_bytes() {
        let path = std::env::temp_dir().join(format!("okx-dated-capture-{}", std::process::id()));
        let store = ResearchArtifactStore::at(&path);
        let reference =
            ReferenceCapture::from_response(INSTRUMENT, bytes(&raw_reference()), EXPIRY - 1000)
                .unwrap();
        let id = reference.publish(&store).unwrap();
        let read = ReferenceCapture::read(&store, &id).unwrap();
        assert_eq!(read, reference);
        assert_eq!(read.contract().unwrap().quote_currency(), "USD");
        let delivery = DeliveryCapture::from_response(
            &store,
            id.clone(),
            bytes(&raw_delivery()),
            EXPIRY + 1000,
        )
        .unwrap();
        let delivery_id = delivery.publish(&store).unwrap();
        let read = DeliveryCapture::read(&store, &delivery_id).unwrap();
        assert_eq!(read.reference_capture_artifact(), &id);
        assert_eq!(
            read.captured_observation(&store).unwrap().available_at_ms,
            EXPIRY + 1000
        );
        let modeled = read.counterfactual_settlement(&store).unwrap();
        assert_eq!(modeled.available_at_ms, EXPIRY);
        assert_eq!(modeled.quote_per_base, Decimal::from_str("125.5").unwrap());
        let mut forged = read;
        forged.quote_per_base = Decimal::ONE;
        let (forged_id, _) = store.publish_evidence(&forged).unwrap();
        assert!(DeliveryCapture::read(&store, &ArtifactId::try_from(forged_id).unwrap()).is_err());
        let mut bad = raw_delivery();
        bad["data"][0]["details"][0]["type"] = json!("exercised");
        assert!(
            DeliveryCapture::from_response(&store, id.clone(), bytes(&bad), EXPIRY + 1000).is_err()
        );
        assert!(
            DeliveryCapture::from_response(&store, id, bytes(&raw_delivery()), EXPIRY - 1).is_err()
        );
        drop(store);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn unsupported_contract_and_reference_projections_fail_closed() {
        for (field, value) in [
            ("instType", json!("SWAP")),
            ("ctMult", json!("2")),
            ("ctType", json!("inverse")),
            ("ctValCcy", json!("USDT")),
            ("settleCcy", json!("BTC")),
            ("settleCcy", json!("USDT")),
            ("instFamily", json!("BTC-USD")),
            ("uly", json!("BTC-USDT")),
            ("ruleType", json!("xperp")),
            ("expTime", json!((EXPIRY + 86_400_000).to_string())),
        ] {
            let mut bad = raw_reference();
            bad["data"][0][field] = value;
            assert!(
                ReferenceCapture::from_response(INSTRUMENT, bytes(&bad), EXPIRY - 1000).is_err()
            );
        }
        let mut duplicate = raw_reference();
        let row = duplicate["data"][0].clone();
        duplicate["data"].as_array_mut().unwrap().push(row);
        assert!(
            ReferenceCapture::from_response(INSTRUMENT, bytes(&duplicate), EXPIRY - 1000).is_err()
        );
        assert!(
            ReferenceCapture::from_response(INSTRUMENT, bytes(&raw_reference()), EXPIRY).is_err()
        );
    }
}
