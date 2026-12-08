use std::collections::{BTreeMap, BTreeSet};

use okx_observation::{
    LiveMarketSnapshot, MarketReadiness, MarketReadinessReport, MarketStreamState,
    ReferenceRegistry,
};
use okx_ws::{Subscription, WsArg};
use serde::Serialize;

use super::{
    PUBLIC_SNAPSHOT_QUALITY_SCHEMA_V2, PublicRuntimeError,
    subscriptions::{
        baseline_subscriptions, connection_fingerprint, required_subscriptions,
        subscription_from_arg,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PublicConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PublicQualitySnapshot {
    pub schema: String,
    pub instrument_id: String,
    pub quality: MarketReadiness,
    pub reference_generation: String,
    pub reference_source_received_at: String,
    pub market_mode: String,
    pub persistent_ws_connected: bool,
    pub connection_state: PublicConnectionState,
    pub connection_generation: u64,
    pub connection_id_fingerprint: Option<String>,
    pub acknowledged_subscriptions: usize,
    pub sequence_continuity_proven: bool,
    pub order_book_seq_id: Option<i64>,
    pub order_book_exchange_timestamp_ms: Option<String>,
    pub oldest_required_receive_ms: Option<u64>,
    pub reason: String,
    pub last_error: Option<String>,
}

#[derive(Debug)]
pub struct PublicRuntimeState {
    pub(super) reference: ReferenceRegistry,
    pub(super) reference_unavailable: Option<String>,
    pub(super) markets: BTreeMap<String, MarketStreamState>,
    pub(super) connection_state: PublicConnectionState,
    pub(super) generation: u64,
    pub(super) connection_id: Option<String>,
    pub(super) acknowledged_subscriptions: BTreeSet<Subscription>,
    pub(super) last_error: Option<String>,
}

impl PublicRuntimeState {
    pub fn new(reference: ReferenceRegistry) -> Self {
        Self {
            reference,
            reference_unavailable: None,
            markets: BTreeMap::new(),
            connection_state: PublicConnectionState::Disconnected,
            generation: 0,
            connection_id: None,
            acknowledged_subscriptions: BTreeSet::new(),
            last_error: None,
        }
    }

    pub fn connection_state(&self) -> PublicConnectionState {
        self.connection_state
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn connection_id(&self) -> Option<&str> {
        self.connection_id.as_deref()
    }

    pub fn reference(&self) -> &ReferenceRegistry {
        &self.reference
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn acknowledged_subscription_count(&self) -> usize {
        self.acknowledged_subscriptions.len()
    }

    pub(super) fn remove_market(&mut self, instrument_id: &str) {
        self.markets.remove(instrument_id);
    }

    pub(super) fn begin_generation(&mut self, generation: u64, demands: &BTreeSet<String>) {
        self.connection_state = PublicConnectionState::Connected;
        self.generation = generation;
        self.connection_id = None;
        self.acknowledged_subscriptions.clear();
        self.last_error = None;

        let reference_generation = self.reference.generation().as_str().to_owned();
        // The public handle can register market demand in the shared state
        // BEFORE its command reaches the coordinator. That pre-created market
        // must move to this connection generation too; otherwise valid frames
        // are rejected as GENERATION_MISMATCH after a startup/reconnect race.
        for market in self.markets.values_mut() {
            market.reset_generation(generation, reference_generation.clone());
        }
        for instrument_id in demands {
            if self.reference.get(instrument_id).is_some()
                && !self.markets.contains_key(instrument_id)
            {
                self.markets.insert(
                    instrument_id.clone(),
                    MarketStreamState::new(
                        instrument_id.clone(),
                        generation,
                        reference_generation.clone(),
                    ),
                );
            }
        }
    }

    pub(super) fn set_disconnected(&mut self, reconnecting: bool, reason: impl Into<String>) {
        self.connection_state = if reconnecting {
            PublicConnectionState::Reconnecting
        } else {
            PublicConnectionState::Disconnected
        };
        self.connection_id = None;
        self.acknowledged_subscriptions.clear();
        self.last_error = Some(reason.into());
    }

    pub(super) fn set_connecting(&mut self) {
        self.connection_state = PublicConnectionState::Connecting;
        self.connection_id = None;
        self.acknowledged_subscriptions.clear();
    }

    pub(super) fn acknowledge(&mut self, arg: &WsArg, connection_id: Option<String>) {
        self.acknowledged_subscriptions
            .insert(subscription_from_arg(arg));
        if connection_id.is_some() {
            self.connection_id = connection_id;
        }
    }

    pub(super) fn unacknowledge(&mut self, arg: &WsArg) {
        self.acknowledged_subscriptions
            .remove(&subscription_from_arg(arg));
    }

    pub(super) fn subscriptions_complete(&self, instrument_id: &str) -> bool {
        let Ok(required) = required_subscriptions(&self.reference, instrument_id) else {
            return false;
        };
        baseline_subscriptions()
            .into_iter()
            .chain(required)
            .all(|subscription| self.acknowledged_subscriptions.contains(&subscription))
    }

    pub fn readiness(
        &self,
        instrument_id: &str,
        now_ms: u64,
        max_age_ms: u64,
        rest_fallback_available: bool,
    ) -> Result<MarketReadinessReport, PublicRuntimeError> {
        let market = self.markets.get(instrument_id).ok_or_else(|| {
            PublicRuntimeError::MarketStateNotInitialized(instrument_id.to_owned())
        })?;
        Ok(market.readiness(
            &self.reference,
            now_ms,
            max_age_ms,
            self.connection_state == PublicConnectionState::Connected,
            self.subscriptions_complete(instrument_id),
            rest_fallback_available,
        ))
    }

    pub fn quality_snapshot(
        &self,
        instrument_id: &str,
        now_ms: u64,
        max_age_ms: u64,
        rest_fallback_available: bool,
    ) -> Result<PublicQualitySnapshot, PublicRuntimeError> {
        let market = self.markets.get(instrument_id).ok_or_else(|| {
            PublicRuntimeError::MarketStateNotInitialized(instrument_id.to_owned())
        })?;
        let readiness =
            self.readiness(instrument_id, now_ms, max_age_ms, rest_fallback_available)?;
        Ok(self.quality_from_readiness(instrument_id, market, readiness))
    }

    /// Central new-risk market gate: no source fallback, one live generation.
    /// Fast price/book and slower derivative-context TTLs are independent.
    pub fn risk_quality_snapshot(
        &self,
        instrument_id: &str,
        now_ms: u64,
        price_max_age_ms: u64,
        context_max_age_ms: u64,
    ) -> Result<PublicQualitySnapshot, PublicRuntimeError> {
        let market = self.markets.get(instrument_id).ok_or_else(|| {
            PublicRuntimeError::MarketStateNotInitialized(instrument_id.to_owned())
        })?;
        let readiness = market.risk_readiness(
            &self.reference,
            now_ms,
            price_max_age_ms,
            context_max_age_ms,
            self.connection_state == PublicConnectionState::Connected,
            self.subscriptions_complete(instrument_id),
        );
        Ok(self.quality_from_readiness(instrument_id, market, readiness))
    }

    fn quality_from_readiness(
        &self,
        instrument_id: &str,
        market: &MarketStreamState,
        readiness: MarketReadinessReport,
    ) -> PublicQualitySnapshot {
        PublicQualitySnapshot {
            schema: PUBLIC_SNAPSHOT_QUALITY_SCHEMA_V2.to_owned(),
            instrument_id: instrument_id.to_owned(),
            quality: readiness.quality,
            reference_generation: self.reference.generation().as_str().to_owned(),
            reference_source_received_at: self
                .reference
                .instrument_source_received_at(instrument_id)
                .unwrap_or(self.reference.source_received_at())
                .to_owned(),
            market_mode: "websocket".to_owned(),
            persistent_ws_connected: self.connection_state == PublicConnectionState::Connected,
            connection_state: self.connection_state,
            connection_generation: self.generation,
            connection_id_fingerprint: self.connection_id.as_deref().map(connection_fingerprint),
            acknowledged_subscriptions: self.acknowledged_subscriptions.len(),
            sequence_continuity_proven: readiness.sequence_continuity_proven,
            order_book_seq_id: market.order_book_seq_id(),
            order_book_exchange_timestamp_ms: market
                .order_book_exchange_timestamp_ms()
                .map(ToOwned::to_owned),
            oldest_required_receive_ms: readiness.oldest_required_receive_ms,
            reason: readiness.reason,
            last_error: self.last_error.clone(),
        }
    }

    /// Atomic WS-only new-risk read: fresh price/book, bounded funding/OI,
    /// complete subscriptions and a single coherent generation.
    pub fn risk_fresh_snapshot(
        &self,
        instrument_id: &str,
        now_ms: u64,
        price_max_age_ms: u64,
        context_max_age_ms: u64,
        source_received_at: impl Into<String>,
    ) -> Result<LiveMarketSnapshot, PublicRuntimeError> {
        let quality = self.risk_quality_snapshot(
            instrument_id,
            now_ms,
            price_max_age_ms,
            context_max_age_ms,
        )?;
        if quality.quality != MarketReadiness::Fresh {
            return Err(PublicRuntimeError::MarketNotFresh(instrument_id.to_owned()));
        }
        self.markets
            .get(instrument_id)
            .ok_or_else(|| PublicRuntimeError::MarketStateNotInitialized(instrument_id.to_owned()))?
            .publish(&self.reference, source_received_at)
            .map_err(Into::into)
    }

    pub fn fresh_snapshot(
        &self,
        instrument_id: &str,
        now_ms: u64,
        max_age_ms: u64,
        source_received_at: impl Into<String>,
    ) -> Result<LiveMarketSnapshot, PublicRuntimeError> {
        let readiness = self.readiness(instrument_id, now_ms, max_age_ms, false)?;
        if readiness.quality != MarketReadiness::Fresh {
            return Err(PublicRuntimeError::MarketNotFresh(instrument_id.to_owned()));
        }
        self.markets
            .get(instrument_id)
            .ok_or_else(|| PublicRuntimeError::MarketStateNotInitialized(instrument_id.to_owned()))?
            .publish(&self.reference, source_received_at)
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn connection_generation_resets_precreated_market_before_demand_command() {
        let reference = ReferenceRegistry::from_public(
            "source-at-start",
            vec![
                serde_json::from_value(json!({
                    "instType": "SWAP",
                    "instId": "BTC-USDT-SWAP",
                    "instFamily": "BTC-USDT",
                    "uly": "BTC-USDT",
                    "state": "live",
                    "ruleType": "normal",
                    "settleCcy": "USDT",
                    "tickSz": "0.1",
                    "lotSz": "0.01",
                    "minSz": "0.01",
                    "maxLmtSz": "1000",
                    "maxMktSz": "1000",
                    "ctType": "linear",
                    "ctVal": "0.01",
                    "ctValCcy": "BTC"
                }))
                .unwrap(),
            ],
        )
        .unwrap();
        let reference_generation = reference.generation().as_str().to_owned();
        let mut state = PublicRuntimeState::new(reference);
        // demand_instrument writes market state before the mpsc demand is
        // received, so the coordinator's demands set is initially empty.
        state.markets.insert(
            "BTC-USDT-SWAP".into(),
            MarketStreamState::new("BTC-USDT-SWAP", 0, reference_generation),
        );
        state.begin_generation(1, &BTreeSet::new());
        assert_eq!(state.markets["BTC-USDT-SWAP"].generation(), 1);
        assert_eq!(state.connection_state(), PublicConnectionState::Connected);
        // A reconnect cannot retain the previous generation's quote/book.
        state.begin_generation(2, &BTreeSet::new());
        assert_eq!(state.markets["BTC-USDT-SWAP"].generation(), 2);
    }
}
