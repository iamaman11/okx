use std::{
    fmt,
    time::{Duration, Instant},
};

use crate::auth::timestamp_now;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{client::OkxRestClient, config::Region, error::OkxError, instrument::InstrumentType};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MarginMode {
    Cross,
    Isolated,
}

impl fmt::Display for MarginMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cross => f.write_str("cross"),
            Self::Isolated => f.write_str("isolated"),
        }
    }
}

impl std::str::FromStr for MarginMode {
    type Err = OkxError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "cross" => Ok(Self::Cross),
            "isolated" => Ok(Self::Isolated),
            other => Err(OkxError::Config(format!(
                "unsupported margin mode '{other}'; expected cross or isolated"
            ))),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AccountConfig {
    #[serde(rename = "acctLv", default)]
    pub account_level: String,
    #[serde(rename = "posMode", default)]
    pub position_mode: String,
    #[serde(rename = "uid", default)]
    pub uid: String,
    #[serde(rename = "mainUid", default)]
    pub main_uid: String,
    #[serde(rename = "type", default)]
    pub account_type: String,
    #[serde(rename = "acctStpMode", default)]
    pub account_stp_mode: String,
    /// Missing source field means unknown, never verified disabled borrowing.
    #[serde(rename = "autoLoan", default)]
    pub auto_loan: Option<bool>,
    #[serde(rename = "greeksType", default)]
    pub greeks_type: String,
    #[serde(rename = "feeType", default)]
    pub fee_type: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub perm: String,
}

/// Exact SPOT borrowing configuration from the existing signed config endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct SpotCashAccountConfig {
    #[serde(flatten)]
    pub account: AccountConfig,
    #[serde(rename = "enableSpotBorrow", default)]
    pub enable_spot_borrow: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Instrument {
    #[serde(rename = "instType", default)]
    pub instrument_type: String,
    #[serde(rename = "instId", default)]
    pub instrument_id: String,
    #[serde(rename = "instFamily", default)]
    pub instrument_family: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub lever: String,
    #[serde(rename = "ctType", default)]
    pub contract_type: String,
    #[serde(rename = "groupId", default)]
    pub fee_group_id: String,
    #[serde(rename = "maxLmtSz", default)]
    pub max_limit_size: String,
    #[serde(rename = "maxMktSz", default)]
    pub max_market_size: String,
    #[serde(rename = "posLmtAmt", default)]
    pub position_limit_amount_usd: String,
    #[serde(rename = "posLmtPct", default)]
    pub position_limit_pct: String,
    #[serde(rename = "maxPlatOILmt", default)]
    pub platform_open_interest_limit_usd: String,
    #[serde(rename = "maxPlatOICoinLmt", default)]
    pub platform_open_interest_limit_coin: String,
    #[serde(rename = "longPosRemainingQuota", default)]
    pub long_position_remaining_quota_usd: String,
    #[serde(rename = "shortPosRemainingQuota", default)]
    pub short_position_remaining_quota_usd: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MaxOrderSize {
    #[serde(rename = "instId", default)]
    pub instrument_id: String,
    #[serde(default)]
    pub ccy: String,
    #[serde(rename = "maxBuy", default)]
    pub max_buy: String,
    #[serde(rename = "maxSell", default)]
    pub max_sell: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LeverageInfo {
    #[serde(rename = "instId", default)]
    pub instrument_id: String,
    #[serde(rename = "mgnMode", default)]
    pub margin_mode: String,
    #[serde(rename = "posSide", default)]
    pub position_side: String,
    #[serde(default)]
    pub lever: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FeeGroup {
    #[serde(rename = "groupId", default)]
    pub group_id: String,
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub taker: String,
    #[serde(rename = "elpMaker", default)]
    pub elp_maker: String,
    #[serde(rename = "rpiMaker", default)]
    pub rpi_maker: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FeeRate {
    #[serde(default)]
    pub level: String,
    #[serde(rename = "ts", default)]
    pub timestamp_ms: String,
    #[serde(rename = "instType", default)]
    pub instrument_type: String,
    #[serde(rename = "ruleType", default)]
    pub rule_type: String,
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub taker: String,
    #[serde(rename = "makerU", default)]
    pub maker_usdt: String,
    #[serde(rename = "takerU", default)]
    pub taker_usdt: String,
    #[serde(rename = "feeGroup", default)]
    pub fee_groups: Vec<FeeGroup>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BalanceSnapshot {
    #[serde(rename = "totalEq", default)]
    pub total_equity: String,
    #[serde(rename = "adjEq", default)]
    pub adjusted_equity: String,
    #[serde(rename = "isoEq", default)]
    pub isolated_equity: String,
    #[serde(rename = "imr", default)]
    pub initial_margin_requirement: String,
    #[serde(rename = "mmr", default)]
    pub maintenance_margin_requirement: String,
    #[serde(rename = "mgnRatio", default)]
    pub margin_ratio: String,
    #[serde(rename = "notionalUsd", default)]
    pub notional_usd: String,
    #[serde(rename = "uTime", default)]
    pub update_time: String,
    #[serde(default)]
    pub details: Vec<BalanceDetail>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BalanceDetail {
    #[serde(rename = "liab", default)]
    pub liabilities: String,
    #[serde(default)]
    pub ccy: String,
    #[serde(rename = "eq", default)]
    pub equity: String,
    #[serde(rename = "cashBal", default)]
    pub cash_balance: String,
    #[serde(rename = "availEq", default)]
    pub available_equity: String,
    #[serde(rename = "availBal", default)]
    pub available_balance: String,
    #[serde(rename = "frozenBal", default)]
    pub frozen_balance: String,
    #[serde(rename = "eqUsd", default)]
    pub equity_usd: String,
    #[serde(rename = "upl", default)]
    pub unrealized_pnl: String,
    #[serde(rename = "uTime", default)]
    pub update_time: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Position {
    #[serde(rename = "instType", default)]
    pub instrument_type: String,
    #[serde(rename = "instId", default)]
    pub instrument_id: String,
    #[serde(default)]
    pub pos: String,
    #[serde(rename = "posSide", default)]
    pub position_side: String,
    #[serde(rename = "mgnMode", default)]
    pub margin_mode: String,
    #[serde(rename = "avgPx", default)]
    pub average_price: String,
    #[serde(rename = "markPx", default)]
    pub mark_price: String,
    #[serde(rename = "liqPx", default)]
    pub liquidation_price: String,
    #[serde(rename = "upl", default)]
    pub unrealized_pnl: String,
    #[serde(rename = "uplRatio", default)]
    pub unrealized_pnl_ratio: String,
    #[serde(default)]
    pub lever: String,
    #[serde(default)]
    pub margin: String,
    #[serde(rename = "imr", default)]
    pub initial_margin_requirement: String,
    #[serde(rename = "mmr", default)]
    pub maintenance_margin_requirement: String,
    #[serde(rename = "mgnRatio", default)]
    pub margin_ratio: String,
    #[serde(rename = "notionalUsd", default)]
    pub notional_usd: String,
    #[serde(default)]
    pub ccy: String,
    #[serde(rename = "cTime", default)]
    pub creation_time: String,
    #[serde(rename = "uTime", default)]
    pub update_time: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AccountPositionRiskBalance {
    #[serde(default)]
    pub ccy: String,
    #[serde(default)]
    pub eq: String,
    #[serde(rename = "disEq", default)]
    pub discounted_equity_usd: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AccountPositionRiskPosition {
    #[serde(rename = "instType", default)]
    pub instrument_type: String,
    #[serde(rename = "mgnMode", default)]
    pub margin_mode: String,
    #[serde(rename = "posId", default)]
    pub position_id: String,
    #[serde(rename = "instId", default)]
    pub instrument_id: String,
    #[serde(default)]
    pub pos: String,
    #[serde(rename = "posSide", default)]
    pub position_side: String,
    #[serde(default)]
    pub ccy: String,
    #[serde(rename = "notionalCcy", default)]
    pub notional_currency: String,
    #[serde(rename = "notionalUsd", default)]
    pub notional_usd: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AccountPositionRiskSnapshot {
    #[serde(rename = "adjEq", default)]
    pub adjusted_equity_usd: String,
    #[serde(rename = "balData", default)]
    pub balances: Vec<AccountPositionRiskBalance>,
    #[serde(rename = "posData", default)]
    pub positions: Vec<AccountPositionRiskPosition>,
    #[serde(default)]
    pub ts: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionBuilderSimPosition {
    #[serde(rename = "instId")]
    pub instrument_id: String,
    #[serde(rename = "pos")]
    pub contracts: String,
    #[serde(rename = "avgPx")]
    pub average_price: String,
    #[serde(rename = "lever")]
    pub leverage: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionBuilderSimAsset {
    #[serde(rename = "ccy")]
    pub currency: String,
    #[serde(rename = "amt")]
    pub amount: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PositionBuilderRequest {
    #[serde(rename = "acctLv")]
    pub account_level: String,
    #[serde(rename = "inclRealPosAndEq")]
    pub include_real_positions_and_equity: bool,
    #[serde(rename = "simPos")]
    pub positions: Vec<PositionBuilderSimPosition>,
    #[serde(rename = "simAsset")]
    pub assets: Vec<PositionBuilderSimAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PositionBuilderPosition {
    #[serde(rename = "instId", default)]
    pub instrument_id: String,
    #[serde(rename = "instType", default)]
    pub instrument_type: String,
    #[serde(rename = "amt", default)]
    pub contracts: String,
    #[serde(rename = "posSide", default)]
    pub position_side: String,
    #[serde(rename = "avgPx", default)]
    pub average_price: String,
    #[serde(rename = "markPx", default)]
    pub mark_price: String,
    #[serde(rename = "floatPnl", default)]
    pub floating_pnl: String,
    #[serde(rename = "imr", default)]
    pub initial_margin_requirement_usd: String,
    #[serde(rename = "mgnRatio", default)]
    pub margin_ratio: String,
    #[serde(rename = "lever", default)]
    pub leverage: String,
    #[serde(rename = "notionalUsd", default)]
    pub notional_usd: String,
    #[serde(rename = "isRealPos", default)]
    pub is_real_position: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PositionBuilderSnapshot {
    #[serde(rename = "eq", default)]
    pub equity_usd: String,
    #[serde(rename = "totalImr", default)]
    pub initial_margin_requirement_usd: String,
    #[serde(rename = "totalMmr", default)]
    pub maintenance_margin_requirement_usd: String,
    #[serde(rename = "marginRatio", default)]
    pub margin_ratio: String,
    #[serde(rename = "upl", default)]
    pub unrealized_pnl_usd: String,
    #[serde(rename = "acctLever", default)]
    pub account_leverage: String,
    #[serde(default)]
    pub ts: String,
    #[serde(default)]
    pub positions: Vec<PositionBuilderPosition>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PendingOrder {
    #[serde(rename = "instType", default)]
    pub instrument_type: String,
    #[serde(rename = "instId", default)]
    pub instrument_id: String,
    #[serde(rename = "ordId", default)]
    pub order_id: String,
    #[serde(rename = "clOrdId", default)]
    pub client_order_id: String,
    #[serde(default)]
    pub side: String,
    #[serde(rename = "posSide", default)]
    pub position_side: String,
    #[serde(rename = "tdMode", default)]
    pub trade_mode: String,
    #[serde(rename = "ordType", default)]
    pub order_type: String,
    #[serde(default)]
    pub px: String,
    #[serde(default)]
    pub sz: String,
    #[serde(rename = "accFillSz", default)]
    pub accumulated_fill_size: String,
    #[serde(rename = "avgPx", default)]
    pub average_fill_price: String,
    #[serde(default)]
    pub state: String,
    #[serde(rename = "reduceOnly", default)]
    pub reduce_only: String,
    #[serde(rename = "cTime", default)]
    pub creation_time: String,
    #[serde(rename = "uTime", default)]
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DerivativeAvailability {
    pub instrument_type: InstrumentType,
    pub instrument_count: usize,
    pub sample_instruments: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountCapabilities {
    pub authenticated: bool,
    pub region: Region,
    pub demo: bool,
    pub rest_base_url: &'static str,
    pub account_level: String,
    pub account_mode: String,
    pub position_mode: String,
    pub is_subaccount: bool,
    pub account_uid_fingerprint: String,
    pub account_type: String,
    pub account_stp_mode: String,
    pub auto_loan: Option<bool>,
    pub greeks_type: String,
    pub fee_type: String,
    pub api_key_label: String,
    pub api_key_permissions: Vec<String>,
    pub api_key_ip_bound: bool,
    pub derivatives: Vec<DerivativeAvailability>,
    pub requested_instrument: String,
    pub requested_instrument_available: bool,
    pub requested_instrument_max_leverage: Option<String>,
    pub requested_fee_group_id: Option<String>,
    pub configured_leverage: Vec<LeverageInfo>,
    pub fee_rates: Vec<FeeRate>,
    pub non_zero_balance_currencies: usize,
    pub open_positions: usize,
    pub warnings: Vec<String>,
}

#[derive(Clone)]
pub struct AccountApi {
    client: OkxRestClient,
}

impl AccountApi {
    pub fn new(client: OkxRestClient) -> Self {
        Self { client }
    }

    pub async fn config(&self) -> Result<AccountConfig, OkxError> {
        self.client
            .private_get::<AccountConfig>("/api/v5/account/config", &[])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| OkxError::Config("OKX returned no account configuration".to_owned()))
    }

    pub async fn config_wait(&self, max_wait: Duration) -> Result<AccountConfig, OkxError> {
        self.client
            .private_get_wait::<AccountConfig>("/api/v5/account/config", &[], max_wait)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| OkxError::Config("OKX returned no account configuration".to_owned()))
    }

    /// Same signed configuration endpoint, retaining the cash borrowing
    /// field for the account connection proof. No additional venue request.
    pub async fn config_with_cash(&self) -> Result<SpotCashAccountConfig, OkxError> {
        let rows = self
            .client
            .private_get::<SpotCashAccountConfig>("/api/v5/account/config", &[])
            .await?;
        let [row] = rows.as_slice() else {
            return Err(OkxError::Response("ACCOUNT_CONFIG_CARDINALITY".into()));
        };
        Ok(row.clone())
    }

    pub async fn spot_cash_config_wait(
        &self,
        max_wait: Duration,
    ) -> Result<SpotCashAccountConfig, OkxError> {
        let rows = self
            .client
            .private_get_wait::<SpotCashAccountConfig>("/api/v5/account/config", &[], max_wait)
            .await?;
        let [row] = rows.as_slice() else {
            return Err(OkxError::Response("SPOT_CONFIG_CARDINALITY".into()));
        };
        Ok(row.clone())
    }

    pub async fn instruments(
        &self,
        instrument_type: InstrumentType,
    ) -> Result<Vec<Instrument>, OkxError> {
        self.client
            .private_get(
                "/api/v5/account/instruments",
                &[("instType", instrument_type.to_string())],
            )
            .await
    }

    pub async fn instrument(
        &self,
        instrument_type: InstrumentType,
        instrument_id: &str,
    ) -> Result<Instrument, OkxError> {
        let rows: Vec<Instrument> = self
            .client
            .private_get(
                "/api/v5/account/instruments",
                &[
                    ("instType", instrument_type.to_string()),
                    ("instId", instrument_id.to_owned()),
                ],
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Err(OkxError::Response(format!(
                "expected exactly one account instrument row for {instrument_id}, found {}",
                rows.len()
            )));
        };
        Ok(row.clone())
    }

    pub async fn max_order_size(
        &self,
        instrument_id: &str,
        margin_mode: MarginMode,
        price: &str,
    ) -> Result<MaxOrderSize, OkxError> {
        let rows: Vec<MaxOrderSize> = self
            .client
            .private_get(
                "/api/v5/account/max-size",
                &[
                    ("instId", instrument_id.to_owned()),
                    ("tdMode", margin_mode.to_string()),
                    ("px", price.to_owned()),
                ],
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Err(OkxError::Response(format!(
                "expected exactly one max-size row for {instrument_id}, found {}",
                rows.len()
            )));
        };
        Ok(row.clone())
    }

    pub async fn leverage(
        &self,
        instrument_id: &str,
        margin_mode: MarginMode,
    ) -> Result<Vec<LeverageInfo>, OkxError> {
        self.client
            .private_get(
                "/api/v5/account/leverage-info",
                &[
                    ("instId", instrument_id.to_owned()),
                    ("mgnMode", margin_mode.to_string()),
                ],
            )
            .await
    }

    /// Deadline-owned authenticated leverage GET. Only LOCAL rate admission
    /// may wait before the HTTP request; there is no retry of sent reads or POST.
    pub async fn leverage_wait(
        &self,
        instrument_id: &str,
        margin_mode: MarginMode,
        max_wait: Duration,
    ) -> Result<Vec<LeverageInfo>, OkxError> {
        self.client
            .private_get_wait(
                "/api/v5/account/leverage-info",
                &[
                    ("instId", instrument_id.to_owned()),
                    ("mgnMode", margin_mode.to_string()),
                ],
                max_wait,
            )
            .await
    }

    /// A non-order configuration write. Caller must hold the single native
    /// execution-owner mutex and independently verify both long/short sides.
    /// Never replay a possibly-sent request after an uncertain outcome.
    pub async fn set_cross_swap_leverage(
        &self,
        instrument_id: &str,
        lever: &str,
    ) -> Result<Vec<LeverageInfo>, OkxError> {
        let path = "/api/v5/account/set-leverage";
        let body = serde_json::json!({
            "instId": instrument_id,
            "mgnMode": "cross",
            "lever": lever,
        });
        let plan = self.client.rate_budget().private_rest_plan(path, &[]);
        let reply: crate::client::ApiEnvelope<LeverageInfo> = self
            .client
            .private_post(path, &body, &timestamp_now(), None, &plan)
            .await?;
        if reply.code != "0" {
            return Err(OkxError::Api {
                code: reply.code,
                message: reply.msg,
            });
        }
        if reply.data.is_empty() {
            return Err(OkxError::Response(
                "set-leverage returned no acknowledgement rows".to_owned(),
            ));
        }
        Ok(reply.data)
    }

    pub async fn fee_rates(
        &self,
        instrument_type: InstrumentType,
        group_id: Option<&str>,
    ) -> Result<Vec<FeeRate>, OkxError> {
        let mut params = vec![("instType", instrument_type.to_string())];
        if let Some(group_id) = group_id.filter(|value| !value.is_empty()) {
            params.push(("groupId", group_id.to_owned()));
        }

        self.client
            .private_get("/api/v5/account/trade-fee", &params)
            .await
    }

    /// SPOT tariffs are scoped to a pair, including incentive-program rates.
    pub async fn fee_rates_for_spot(
        &self,
        instrument_id: &str,
        max_wait: Option<Duration>,
    ) -> Result<Vec<FeeRate>, OkxError> {
        if instrument_id.trim().is_empty() {
            return Err(OkxError::Response("SPOT_FEE_PAIR_MISSING".into()));
        }
        let params = [
            ("instType", InstrumentType::Spot.to_string()),
            ("instId", instrument_id.to_owned()),
        ];
        match max_wait {
            Some(wait) => {
                self.client
                    .private_get_wait("/api/v5/account/trade-fee", &params, wait)
                    .await
            }
            None => {
                self.client
                    .private_get("/api/v5/account/trade-fee", &params)
                    .await
            }
        }
    }

    pub async fn fee_rates_for_family(
        &self,
        instrument_type: InstrumentType,
        instrument_family: &str,
    ) -> Result<Vec<FeeRate>, OkxError> {
        self.client
            .private_get(
                "/api/v5/account/trade-fee",
                &[
                    ("instType", instrument_type.to_string()),
                    ("instFamily", instrument_family.to_owned()),
                ],
            )
            .await
    }

    /// Deadline-owned authenticated fee GET, same exact family scope as
    /// fee_rates_for_family. Only local no-send read admission may wait.
    pub async fn fee_rates_for_family_wait(
        &self,
        instrument_type: InstrumentType,
        instrument_family: &str,
        max_wait: Duration,
    ) -> Result<Vec<FeeRate>, OkxError> {
        self.client
            .private_get_wait(
                "/api/v5/account/trade-fee",
                &[
                    ("instType", instrument_type.to_string()),
                    ("instFamily", instrument_family.to_owned()),
                ],
                max_wait,
            )
            .await
    }

    pub async fn balance(&self) -> Result<BalanceSnapshot, OkxError> {
        self.client
            .private_get::<BalanceSnapshot>("/api/v5/account/balance", &[])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| OkxError::Config("OKX returned no account balance snapshot".to_owned()))
    }

    /// An opt-in bounded read for a deadline-owned trade assessment.
    /// Only local rate admission waits; neither sent HTTP nor exchange errors retry.
    pub async fn balance_wait(&self, max_wait: Duration) -> Result<BalanceSnapshot, OkxError> {
        self.client
            .private_get_wait::<BalanceSnapshot>("/api/v5/account/balance", &[], max_wait)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| OkxError::Config("OKX returned no account balance snapshot".to_owned()))
    }

    /// Cash preview must not silently select one row from an ambiguous response.
    pub async fn spot_cash_balance_wait(
        &self,
        max_wait: Duration,
    ) -> Result<BalanceSnapshot, OkxError> {
        let rows = self
            .client
            .private_get_wait::<BalanceSnapshot>("/api/v5/account/balance", &[], max_wait)
            .await?;
        let [row] = rows.as_slice() else {
            return Err(OkxError::Response("SPOT_BALANCE_CARDINALITY".into()));
        };
        Ok(row.clone())
    }

    pub async fn positions(&self) -> Result<Vec<Position>, OkxError> {
        self.client
            .private_get("/api/v5/account/positions", &[])
            .await
    }

    pub async fn positions_wait(&self, max_wait: Duration) -> Result<Vec<Position>, OkxError> {
        self.client
            .private_get_wait("/api/v5/account/positions", &[], max_wait)
            .await
    }

    pub async fn account_position_risk(&self) -> Result<AccountPositionRiskSnapshot, OkxError> {
        let rows: Vec<AccountPositionRiskSnapshot> = self
            .client
            .private_get("/api/v5/account/account-position-risk", &[])
            .await?;
        let [row] = rows.as_slice() else {
            return Err(OkxError::Response(format!(
                "expected exactly one account-position-risk row, found {}",
                rows.len()
            )));
        };
        Ok(row.clone())
    }

    pub async fn position_builder(
        &self,
        request: &PositionBuilderRequest,
    ) -> Result<PositionBuilderSnapshot, OkxError> {
        let rows: Vec<PositionBuilderSnapshot> = self
            .client
            .private_read_post("/api/v5/account/position-builder", request)
            .await?;
        let [row] = rows.as_slice() else {
            return Err(OkxError::Response(format!(
                "expected exactly one position-builder row, found {}",
                rows.len()
            )));
        };
        Ok(row.clone())
    }

    pub async fn pending_orders(&self) -> Result<Vec<PendingOrder>, OkxError> {
        self.pending_orders_inner(None).await
    }

    /// Every page shares the caller's monotonic deadline, not a fresh retry window.
    pub async fn pending_orders_until(
        &self,
        until: Instant,
    ) -> Result<Vec<PendingOrder>, OkxError> {
        self.pending_orders_inner(Some(until)).await
    }

    async fn pending_orders_inner(
        &self,
        until: Option<Instant>,
    ) -> Result<Vec<PendingOrder>, OkxError> {
        const PAGE_LIMIT: usize = 100;
        const MAX_PAGES: usize = 10;

        let mut orders = Vec::new();
        let mut after: Option<String> = None;

        for _ in 0..MAX_PAGES {
            let mut params = vec![("limit", PAGE_LIMIT.to_string())];
            if let Some(after) = after.as_ref() {
                params.push(("after", after.clone()));
            }

            let page: Vec<PendingOrder> = if let Some(until) = until {
                self.client
                    .private_get_wait(
                        "/api/v5/trade/orders-pending",
                        &params,
                        until.saturating_duration_since(Instant::now()),
                    )
                    .await?
            } else {
                self.client
                    .private_get("/api/v5/trade/orders-pending", &params)
                    .await?
            };
            let page_len = page.len();

            if page_len == 0 {
                return Ok(orders);
            }

            let next_after = page
                .last()
                .map(|order| order.order_id.trim())
                .filter(|order_id| !order_id.is_empty())
                .ok_or_else(|| {
                    OkxError::Response(
                        "pending-order page is missing a terminal order id".to_owned(),
                    )
                })?
                .to_owned();

            if after.as_deref() == Some(next_after.as_str()) {
                return Err(OkxError::Response(
                    "pending-order pagination did not advance".to_owned(),
                ));
            }

            orders.extend(page);
            if page_len < PAGE_LIMIT {
                return Ok(orders);
            }
            after = Some(next_after);
        }

        Err(OkxError::Response(
            "pending orders exceed bounded bootstrap capacity of 1000".to_owned(),
        ))
    }

    pub async fn probe_capabilities(
        &self,
        requested_instrument: &str,
        margin_mode: MarginMode,
    ) -> Result<AccountCapabilities, OkxError> {
        let environment = self.client.environment();
        let config = self.config().await?;

        let swap = self.instruments(InstrumentType::Swap).await?;
        let futures = self.instruments(InstrumentType::Futures).await?;
        let balance = self.balance().await?;
        let positions = self.positions().await?;

        let mut derivatives = Vec::new();
        if !swap.is_empty() {
            derivatives.push(availability(InstrumentType::Swap, &swap));
        }
        if !futures.is_empty() {
            derivatives.push(availability(InstrumentType::Futures, &futures));
        }

        let selected = swap
            .iter()
            .map(|instrument| (InstrumentType::Swap, instrument))
            .chain(
                futures
                    .iter()
                    .map(|instrument| (InstrumentType::Futures, instrument)),
            )
            .find(|(_, instrument)| instrument.instrument_id == requested_instrument);

        let mut warnings = Vec::new();
        let mut configured_leverage = Vec::new();
        let mut fee_rates = Vec::new();
        let mut requested_instrument_max_leverage = None;
        let mut requested_fee_group_id = None;

        if let Some((instrument_type, instrument)) = selected {
            requested_instrument_max_leverage = non_empty(&instrument.lever).map(ToOwned::to_owned);
            requested_fee_group_id = non_empty(&instrument.fee_group_id).map(ToOwned::to_owned);

            match self.leverage(requested_instrument, margin_mode).await {
                Ok(value) => configured_leverage = value,
                Err(error) => warnings.push(format!("leverage probe unavailable: {error}")),
            }

            match self
                .fee_rates(instrument_type, requested_fee_group_id.as_deref())
                .await
            {
                Ok(value) => fee_rates = value,
                Err(error) => warnings.push(format!("fee-rate probe unavailable: {error}")),
            }
        } else {
            warnings.push(format!(
                "requested instrument '{requested_instrument}' is not available to this account"
            ));
        }

        Ok(AccountCapabilities {
            authenticated: true,
            region: environment.region,
            demo: environment.demo,
            rest_base_url: environment.rest_base_url(),
            account_level: config.account_level.clone(),
            account_mode: account_mode_name(&config.account_level).to_owned(),
            position_mode: config.position_mode.clone(),
            is_subaccount: !config.uid.is_empty()
                && !config.main_uid.is_empty()
                && config.uid != config.main_uid,
            account_uid_fingerprint: account_uid_fingerprint(&config.uid),
            account_type: account_type_name(&config.account_type).to_owned(),
            account_stp_mode: config.account_stp_mode,
            auto_loan: config.auto_loan,
            greeks_type: config.greeks_type,
            fee_type: config.fee_type,
            api_key_label: config.label,
            api_key_permissions: config
                .perm
                .split(',')
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
                .collect(),
            api_key_ip_bound: !config.ip.trim().is_empty(),
            derivatives,
            requested_instrument: requested_instrument.to_owned(),
            requested_instrument_available: selected.is_some(),
            requested_instrument_max_leverage,
            requested_fee_group_id,
            configured_leverage,
            fee_rates,
            non_zero_balance_currencies: balance.details.len(),
            open_positions: positions.len(),
            warnings,
        })
    }
}

fn availability(
    instrument_type: InstrumentType,
    instruments: &[Instrument],
) -> DerivativeAvailability {
    DerivativeAvailability {
        instrument_type,
        instrument_count: instruments.len(),
        sample_instruments: instruments
            .iter()
            .filter(|instrument| instrument.state == "live")
            .take(5)
            .map(|instrument| instrument.instrument_id.clone())
            .collect(),
    }
}

fn non_empty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

pub fn account_mode_name(account_level: &str) -> &'static str {
    match account_level {
        "1" => "spot",
        "2" => "futures",
        "3" => "multi_currency_margin",
        "4" => "portfolio_margin",
        _ => "unknown",
    }
}

pub fn account_uid_fingerprint(uid: &str) -> String {
    let digest = Sha256::digest(uid.as_bytes());
    format!("{digest:x}")
}

pub fn account_type_name(account_type: &str) -> &'static str {
    match account_type {
        "0" => "main",
        "1" => "standard_subaccount",
        "2" => "managed_trading_subaccount",
        "5" => "custody_copper",
        "9" => "managed_trading_copper",
        "12" => "custody_komainu",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::{account_mode_name, account_type_name};

    #[test]
    fn position_builder_snapshot_matches_documented_multi_currency_shape() {
        let snapshot: super::PositionBuilderSnapshot = serde_json::from_value(serde_json::json!({
            "eq": "5000",
            "totalImr": "371.25",
            "totalMmr": "185.625",
            "marginRatio": "26.936026936",
            "upl": "12.5",
            "acctLever": "0.223",
            "ts": "1791030000000",
            "positions": [
                {
                    "instId": "BTC-USDT-SWAP",
                    "instType": "SWAP",
                    "amt": "1",
                    "posSide": "net",
                    "avgPx": "84741.5",
                    "markPx": "84800",
                    "floatPnl": "0.585",
                    "imr": "282.6666666667",
                    "mgnRatio": "10",
                    "lever": "3",
                    "notionalUsd": "848",
                    "isRealPos": false
                }
            ]
        }))
        .expect("documented position-builder shape");

        assert_eq!(snapshot.equity_usd, "5000");
        assert_eq!(snapshot.initial_margin_requirement_usd, "371.25");
        assert_eq!(snapshot.maintenance_margin_requirement_usd, "185.625");
        assert_eq!(snapshot.margin_ratio, "26.936026936");
        assert_eq!(snapshot.unrealized_pnl_usd, "12.5");
        assert_eq!(snapshot.account_leverage, "0.223");
        assert_eq!(snapshot.ts, "1791030000000");
        assert_eq!(snapshot.positions.len(), 1);
        assert_eq!(snapshot.positions[0].contracts, "1");
        assert_eq!(snapshot.positions[0].notional_usd, "848");
        assert!(!snapshot.positions[0].is_real_position);
    }

    #[test]
    fn maps_documented_account_levels() {
        assert_eq!(account_mode_name("1"), "spot");
        assert_eq!(account_mode_name("2"), "futures");
        assert_eq!(account_mode_name("3"), "multi_currency_margin");
        assert_eq!(account_mode_name("4"), "portfolio_margin");
        assert_eq!(account_mode_name(""), "unknown");
    }

    #[test]
    fn maps_documented_account_types() {
        assert_eq!(account_type_name("0"), "main");
        assert_eq!(account_type_name("1"), "standard_subaccount");
        assert_eq!(account_type_name("2"), "managed_trading_subaccount");
        assert_eq!(account_type_name(""), "unknown");
    }
}
