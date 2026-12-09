use jiff::Timestamp;
use okx_api::account::SpotCashAccountConfig;
use okx_api::{
    AccountApi, AccountConfig, AccountHistoryApi, AccountPositionRiskSnapshot, AssetApi, FeeRate,
    InstrumentType, LeverageInfo, MarginMode, OkxError, OkxRestClient,
    PendingAccountAlgoRiskInventory, PendingDerivativeAlgoRiskInventory,
    PendingProtectiveAlgoInventory, PositionBuilderRequest, PositionBuilderSnapshot, TradeApi,
};
use okx_observation::{
    AccountError, AccountLedgerError, AccountLedgerFacts, AccountSnapshot, ExecutionFillEvidence,
    FeeScheduleError, FeeScheduleInput, FeeScheduleSnapshot, InstrumentRulesSnapshot,
    TradingCapabilitiesError, TradingCapabilitiesInput, TradingCapabilitiesSnapshot,
    normalize_execution_fill_history,
};
use okx_trade_execution::risk::SpotBuyFeeCurrency;
use rust_decimal::Decimal;
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use thiserror::Error;
use tokio::sync::Mutex;

#[derive(Debug, Error)]
pub enum AccountBootstrapError {
    #[error("OKX observer API key is not strictly read-only")]
    PermissionRejected,

    #[error("OKX private API error: {0}")]
    Api(#[from] OkxError),

    #[error("account normalization error: {0}")]
    Normalize(#[from] AccountError),

    #[error("ACCOUNT_SOURCE_DEADLINE_EXCEEDED")]
    SourceDeadline,

    #[error("{0}")]
    SpotCashSource(&'static str),
}

#[derive(Debug, Error)]
pub enum AccountLedgerBootstrapError {
    #[error("OKX observer API key is not strictly read-only")]
    PermissionRejected,

    #[error("ACCOUNT_LEDGER_SOURCE_DEADLINE_EXCEEDED")]
    SourceDeadline,

    #[error("OKX private API error: {0}")]
    Api(#[from] OkxError),

    #[error("account ledger normalization error: {0}")]
    Normalize(#[from] AccountLedgerError),
}

#[derive(Debug, Error)]
pub enum ConfiguredLeverageBootstrapError {
    #[error("OKX observer API key is not strictly read-only")]
    PermissionRejected,

    #[error("OKX private API error: {0}")]
    Api(#[from] OkxError),

    #[error(
        "expected exactly one configured leverage row for {instrument}/{margin_mode}/{position_side}, found {found}"
    )]
    Ambiguous {
        instrument: String,
        margin_mode: String,
        position_side: String,
        found: usize,
    },

    #[error("configured leverage is empty")]
    Empty,
}

#[derive(Debug, Error)]
pub enum TradingCapabilitiesBootstrapError {
    #[error("OKX observer API key is not strictly read-only")]
    PermissionRejected,

    #[error("OKX private API error: {0}")]
    Api(#[from] OkxError),

    #[error("fee capability assembly error: {0}")]
    Fee(#[from] FeeScheduleBootstrapError),

    #[error("trading capability normalization error: {0}")]
    Normalize(#[from] TradingCapabilitiesError),
}

#[derive(Debug, Error)]
pub enum FeeScheduleBootstrapError {
    #[error("OKX observer API key is not strictly read-only")]
    PermissionRejected,

    #[error("OKX private API error: {0}")]
    Api(#[from] OkxError),

    #[error("fee reference field '{0}' is unavailable")]
    ReferenceIncomplete(&'static str),

    #[error("fee response is inconsistent: {0}")]
    ResponseInconsistent(String),

    #[error("fee normalization error: {0}")]
    Normalize(#[from] FeeScheduleError),
}

// The observer credential belongs to one account; never share its configuration across UIDs.
// The 2s bound matches the narrow account/config rate-limit window, not risk-source freshness.
const OBSERVER_CONFIG_MAX_REUSE_AGE: Duration = Duration::from_secs(2);

struct ObservedConfig {
    config: AccountConfig,
    received_at: Timestamp,
    sampled_at: Instant,
}

#[derive(Default)]
struct ObserverConfigCache {
    current: Mutex<Option<ObservedConfig>>,
}

impl ObserverConfigCache {
    /// K4: force a new authenticated config read after the central HELD
    /// response; never satisfy post-HELD causality from the 2s cache.
    async fn read_fresh<F, Fut>(&self, fetch: F) -> Result<(AccountConfig, Timestamp), OkxError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<AccountConfig, OkxError>>,
    {
        let mut current = self.current.lock().await;
        *current = None;
        let config = fetch().await?;
        // Receipt and cache age start after authenticated HTTP read completes.
        let received_at = Timestamp::now();
        let sampled_at = Instant::now();
        *current = Some(ObservedConfig {
            config: config.clone(),
            received_at,
            sampled_at,
        });
        Ok((config, received_at))
    }

    /// Lock across the one authenticated read: concurrent callers share the same proof.
    /// Failed refreshes discard expired proof; no stale success/fallback is possible.
    async fn read<F, Fut>(&self, fetch: F) -> Result<(AccountConfig, Timestamp), OkxError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<AccountConfig, OkxError>>,
    {
        let mut current = self.current.lock().await;
        if let Some(proof) = current.as_ref()
            && proof.sampled_at.elapsed() < OBSERVER_CONFIG_MAX_REUSE_AGE
        {
            return Ok((proof.config.clone(), proof.received_at));
        }
        *current = None;
        let config = fetch().await?;
        // Ordinary read matches post-HELD receipt timing; no fictitiously old proof.
        let received_at = Timestamp::now();
        let sampled_at = Instant::now();
        *current = Some(ObservedConfig {
            config: config.clone(),
            received_at,
            sampled_at,
        });
        Ok((config, received_at))
    }
}

/// Read-only cash balance evidence. It does not reserve funds or authorize an order.
#[derive(Debug, Clone)]
pub struct SpotCashFunds {
    pub quote_currency: String,
    pub available_quote: Decimal,
    pub usd_per_quote: Decimal,
    pub fee_currency: SpotBuyFeeCurrency,
    pub observed_at_ms: i64,
}

#[derive(Clone)]
pub struct AccountBootstrapper {
    api: AccountApi,
    config_cache: Arc<ObserverConfigCache>,
    history: AccountHistoryApi,
    asset: AssetApi,
    trade: TradeApi,
}

impl AccountBootstrapper {
    pub fn new(client: OkxRestClient) -> Self {
        Self {
            api: AccountApi::new(client.clone()),
            config_cache: Arc::new(ObserverConfigCache::default()),
            history: AccountHistoryApi::new(client.clone()),
            asset: AssetApi::new(client.clone()),
            trade: TradeApi::new(client),
        }
    }

    async fn observer_config(&self) -> Result<(AccountConfig, Timestamp), OkxError> {
        self.config_cache.read(|| self.api.config()).await
    }

    async fn observer_config_until(
        &self,
        until: Instant,
    ) -> Result<(AccountConfig, Timestamp), OkxError> {
        self.config_cache
            .read(|| async {
                self.api
                    .config_wait(until.saturating_duration_since(Instant::now()))
                    .await
            })
            .await
    }

    async fn fresh_observer_config_until(
        &self,
        until: Instant,
    ) -> Result<(AccountConfig, Timestamp), OkxError> {
        // K4: still forces a *new* after-HELD signed config observation.
        // Waiting here admits only a LOCAL no-send private GET in the
        // existing native rate domain. No exchange/POST retry or stale cache.
        self.config_cache
            .read_fresh(|| async {
                self.api
                    .config_wait(until.saturating_duration_since(Instant::now()))
                    .await
            })
            .await
    }

    /// One fresh signed config and balance read in the existing observer.
    /// The initial supported mode is SPOT with borrowing explicitly disabled.
    pub async fn spot_cash_funds_until(
        &self,
        expected_uid: &str,
        quote_currency: &str,
        until: Instant,
    ) -> Result<SpotCashFunds, AccountBootstrapError> {
        tokio::time::timeout_at(until.into(), async {
            let config = self
                .api
                .spot_cash_config_wait(until.saturating_duration_since(Instant::now()))
                .await?;
            let observed_at_ms = Timestamp::now().as_millisecond();
            let balance = self
                .api
                .spot_cash_balance_wait(until.saturating_duration_since(Instant::now()))
                .await?;
            if !crate::config::evidence_fresh(
                observed_at_ms,
                Timestamp::now().as_millisecond(),
                crate::config::ACCOUNT_MAX_AGE_MS,
            ) {
                return Err(AccountBootstrapError::SpotCashSource(
                    "SPOT_CASH_SOURCE_STALE",
                ));
            }
            normalize_spot_cash_funds(
                config,
                balance,
                expected_uid,
                quote_currency,
                observed_at_ms,
            )
        })
        .await
        .map_err(|_| AccountBootstrapError::SourceDeadline)?
    }

    pub async fn fee_schedule(
        &self,
        rules: &InstrumentRulesSnapshot,
    ) -> Result<FeeScheduleSnapshot, FeeScheduleBootstrapError> {
        let (config, _) = self.observer_config().await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| FeeScheduleBootstrapError::PermissionRejected)?;
        self.fee_schedule_authorized(rules, None).await
    }

    /// An after-HELD tariff source cannot be refreshed through an invented
    /// cache timestamp. Local no-send GET capacity may be awaited only inside
    /// the original command deadline; the fee bytes still come from OKX.
    pub async fn fee_schedule_until(
        &self,
        rules: &InstrumentRulesSnapshot,
        until: Instant,
    ) -> Result<FeeScheduleSnapshot, FeeScheduleBootstrapError> {
        let (config, _) = self.observer_config_until(until).await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| FeeScheduleBootstrapError::PermissionRejected)?;
        self.fee_schedule_authorized(rules, Some(until)).await
    }

    async fn fee_schedule_authorized(
        &self,
        rules: &InstrumentRulesSnapshot,
        until: Option<Instant>,
    ) -> Result<FeeScheduleSnapshot, FeeScheduleBootstrapError> {
        let instrument = &rules.instrument;
        let spot = instrument.instrument_type == InstrumentType::Spot;
        let scope = if spot {
            if instrument.instrument_id.trim().is_empty() {
                return Err(FeeScheduleBootstrapError::ReferenceIncomplete("instId"));
            }
            instrument.instrument_id.as_str()
        } else {
            instrument
                .instrument_family
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .ok_or(FeeScheduleBootstrapError::ReferenceIncomplete("instFamily"))?
        };
        let expected_group = instrument
            .fee_group_id
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or(FeeScheduleBootstrapError::ReferenceIncomplete("groupId"))?;

        // The signed source is instrument-specific for SPOT, family-specific
        // for derivatives. Waiting admits only a local, not-sent read.
        let rows = if spot {
            self.api
                .fee_rates_for_spot(
                    scope,
                    until.map(|deadline| deadline.saturating_duration_since(Instant::now())),
                )
                .await?
        } else if let Some(until) = until {
            self.api
                .fee_rates_for_family_wait(
                    instrument.instrument_type,
                    scope,
                    until.saturating_duration_since(Instant::now()),
                )
                .await?
        } else {
            self.api
                .fee_rates_for_family(instrument.instrument_type, scope)
                .await?
        };
        let source_received_at = format!("{:.3}", Timestamp::now());
        normalize_fee_schedule(
            &instrument.instrument_id,
            &rules.reference_generation,
            &instrument.instrument_type.to_string(),
            scope,
            expected_group,
            source_received_at,
            rows,
        )
    }

    pub async fn trading_capabilities(
        &self,
        rules: &InstrumentRulesSnapshot,
        margin_mode: MarginMode,
    ) -> Result<TradingCapabilitiesSnapshot, TradingCapabilitiesBootstrapError> {
        let (config, _) = self.observer_config().await?;
        let permissions = strict_read_only_permissions(&config.perm)
            .map_err(|_| TradingCapabilitiesBootstrapError::PermissionRejected)?;

        let account_instruments = self
            .api
            .instruments(rules.instrument.instrument_type)
            .await?;
        let selected = account_instruments
            .into_iter()
            .find(|instrument| instrument.instrument_id == rules.instrument.instrument_id);

        let mut warnings = Vec::new();
        let (available_to_account, account_max_leverage, configured_leverage, fee_schedule) =
            if let Some(instrument) = selected {
                let configured_leverage = match self
                    .api
                    .leverage(&rules.instrument.instrument_id, margin_mode)
                    .await
                {
                    Ok(rows) => rows,
                    Err(error) => {
                        warnings.push(format!("configured leverage unavailable: {error}"));
                        Vec::new()
                    }
                };

                let fee = self.fee_schedule_authorized(rules, None).await?;
                (
                    true,
                    non_empty_owned(instrument.lever),
                    configured_leverage,
                    Some(fee),
                )
            } else {
                warnings.push(format!(
                    "instrument '{}' is not available to the authenticated account",
                    rules.instrument.instrument_id
                ));
                (false, None, Vec::new(), None)
            };

        let source_received_at = format!("{:.3}", Timestamp::now());
        Ok(TradingCapabilitiesSnapshot::from_input(
            TradingCapabilitiesInput {
                source_received_at,
                config,
                api_key_permissions: permissions,
                rules: rules.clone(),
                available_to_account,
                account_max_leverage,
                requested_margin_mode: margin_mode.to_string(),
                configured_leverage,
                fee_schedule,
                warnings,
            },
        )?)
    }

    pub async fn configured_leverage(
        &self,
        instrument_id: &str,
        margin_mode: MarginMode,
        position_side: &str,
    ) -> Result<String, ConfiguredLeverageBootstrapError> {
        let (config, _) = self.observer_config().await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| ConfiguredLeverageBootstrapError::PermissionRejected)?;

        let rows = self.api.leverage(instrument_id, margin_mode).await?;
        select_configured_leverage(
            &rows,
            instrument_id,
            &margin_mode.to_string(),
            position_side,
        )
    }

    /// Deadline-owned source check used by the original Native Execute,
    /// before any venue POST. Rejects ambiguous/absent/mismatched leverage
    /// exactly as configured_leverage does.
    pub async fn configured_leverage_until(
        &self,
        instrument_id: &str,
        margin_mode: MarginMode,
        position_side: &str,
        until: Instant,
    ) -> Result<String, ConfiguredLeverageBootstrapError> {
        let (config, _) = self.observer_config_until(until).await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| ConfiguredLeverageBootstrapError::PermissionRejected)?;

        let rows = self
            .api
            .leverage_wait(
                instrument_id,
                margin_mode,
                until.saturating_duration_since(Instant::now()),
            )
            .await?;
        select_configured_leverage(
            &rows,
            instrument_id,
            &margin_mode.to_string(),
            position_side,
        )
    }

    pub async fn position_builder_oracle(
        &self,
        request: &PositionBuilderRequest,
    ) -> Result<PositionBuilderSnapshot, AccountBootstrapError> {
        let (config, _) = self.observer_config().await?;
        strict_read_only_permissions(&config.perm)?;
        Ok(self.api.position_builder(request).await?)
    }

    pub async fn account_position_risk_oracle(
        &self,
    ) -> Result<AccountPositionRiskSnapshot, AccountBootstrapError> {
        let (config, _) = self.observer_config().await?;
        strict_read_only_permissions(&config.perm)?;
        Ok(self.api.account_position_risk().await?)
    }

    pub async fn execution_fills(
        &self,
        instrument_type: InstrumentType,
        instrument_id: &str,
        order_id: &str,
        client_order_id: &str,
    ) -> Result<ExecutionFillEvidence, AccountLedgerBootstrapError> {
        let (config, _) = self.observer_config().await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| AccountLedgerBootstrapError::PermissionRejected)?;
        let history = self
            .history
            .fills_history_for_order(instrument_type, instrument_id, order_id)
            .await?;
        Ok(normalize_execution_fill_history(
            &instrument_type.to_string(),
            instrument_id,
            order_id,
            client_order_id,
            &history,
        )?)
    }

    pub async fn pending_protective_algos(
        &self,
    ) -> Result<PendingProtectiveAlgoInventory, AccountLedgerBootstrapError> {
        let (config, _) = self.observer_config().await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| AccountLedgerBootstrapError::PermissionRejected)?;
        Ok(self.trade.pending_protective_algos().await?)
    }

    /// Complete bounded derivatives algo enumeration for central Risk Census.
    /// It uses the same authenticated observer client and Read permission.
    /// A full page is marked incomplete; no retry, guessed zero or fallback.
    pub async fn pending_derivative_risk_algos(
        &self,
    ) -> Result<PendingDerivativeAlgoRiskInventory, AccountLedgerBootstrapError> {
        let (config, _) = self.observer_config().await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| AccountLedgerBootstrapError::PermissionRejected)?;
        Ok(self.trade.pending_derivative_risk_algos().await?)
    }

    /// A managed-position protection read must never treat a LOCAL/NO-SEND
    /// private config rate defer as proof that a live stop is missing. Only
    /// the authenticated read can proceed, within the caller's finite
    /// deadline. No cached algo coverage or substitute risk authority.
    pub async fn pending_derivative_risk_algos_until(
        &self,
        until: Instant,
    ) -> Result<PendingDerivativeAlgoRiskInventory, AccountLedgerBootstrapError> {
        if Instant::now() >= until {
            return Err(AccountLedgerBootstrapError::SourceDeadline);
        }
        let (config, _) = self.observer_config_until(until).await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| AccountLedgerBootstrapError::PermissionRejected)?;
        tokio::time::timeout_at(
            until.into(),
            self.trade.pending_derivative_risk_algos_until(until),
        )
        .await
        .map_err(|_| AccountLedgerBootstrapError::SourceDeadline)?
        .map_err(AccountLedgerBootstrapError::from)
    }

    /// Account-wide pending algo inventory using the same strict read-only
    /// observer key and the caller's original finite deadline.
    pub async fn pending_account_algo_risk_until(
        &self,
        until: Instant,
    ) -> Result<PendingAccountAlgoRiskInventory, AccountLedgerBootstrapError> {
        if Instant::now() >= until {
            return Err(AccountLedgerBootstrapError::SourceDeadline);
        }
        let (config, _) = self.observer_config_until(until).await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| AccountLedgerBootstrapError::PermissionRejected)?;
        tokio::time::timeout_at(
            until.into(),
            self.trade.pending_account_algo_risk_until(until),
        )
        .await
        .map_err(|_| AccountLedgerBootstrapError::SourceDeadline)?
        .map_err(AccountLedgerBootstrapError::from)
    }

    pub async fn ledger_facts(
        &self,
        snapshot: &AccountSnapshot,
    ) -> Result<AccountLedgerFacts, AccountLedgerBootstrapError> {
        let (config, config_received_at) = self.observer_config().await?;
        strict_read_only_permissions(&config.perm)
            .map_err(|_| AccountLedgerBootstrapError::PermissionRejected)?;

        let (
            funding_balances,
            positions_swap,
            positions_futures,
            orders_swap,
            orders_futures,
            fills_swap,
            fills_futures,
            bills,
        ) = tokio::try_join!(
            self.asset.funding_balances(),
            self.history.positions_history(InstrumentType::Swap),
            self.history.positions_history(InstrumentType::Futures),
            self.history.orders_history(InstrumentType::Swap),
            self.history.orders_history(InstrumentType::Futures),
            self.history.fills_history(InstrumentType::Swap),
            self.history.fills_history(InstrumentType::Futures),
            self.history.bills_history(),
        )?;

        let source_received_at = format!("{config_received_at:.3}");
        Ok(AccountLedgerFacts::from_okx(
            source_received_at,
            snapshot,
            config,
            funding_balances,
            vec![
                ("SWAP".to_owned(), positions_swap),
                ("FUTURES".to_owned(), positions_futures),
            ],
            vec![
                ("SWAP".to_owned(), orders_swap),
                ("FUTURES".to_owned(), orders_futures),
            ],
            vec![
                ("SWAP".to_owned(), fills_swap),
                ("FUTURES".to_owned(), fills_futures),
            ],
            bills,
        )?)
    }

    pub async fn snapshot(&self) -> Result<AccountSnapshot, AccountBootstrapError> {
        let (config, config_received_at) = self.observer_config().await?;
        self.snapshot_from_config(config, config_received_at, None)
            .await
    }

    /// Reduction-only assessment: preserve the same authenticated REST facts
    /// but permit a bounded wait for local no-send read capacity. The caller's
    /// monotonic deadline covers config, every paginated read and normalization.
    /// No stale-cache fallback, exchange retry, or trading POST occurs here.
    pub async fn snapshot_until(
        &self,
        until: Instant,
    ) -> Result<AccountSnapshot, AccountBootstrapError> {
        if Instant::now() >= until {
            return Err(AccountBootstrapError::SourceDeadline);
        }
        tokio::time::timeout_at(until.into(), async {
            let (config, config_received_at) = self.observer_config_until(until).await?;
            self.snapshot_from_config(config, config_received_at, Some(until))
                .await
        })
        .await
        .map_err(|_| AccountBootstrapError::SourceDeadline)?
    }

    /// Used only after HELD: a fresh OKX config call, followed by fresh
    /// balance/positions/orders; any failure blocks BEGIN_POST.
    pub async fn snapshot_after_held_until(
        &self,
        until: Instant,
    ) -> Result<AccountSnapshot, AccountBootstrapError> {
        if Instant::now() >= until {
            return Err(AccountBootstrapError::SourceDeadline);
        }
        tokio::time::timeout_at(until.into(), async {
            let (config, config_received_at) = self.fresh_observer_config_until(until).await?;
            self.snapshot_from_config(config, config_received_at, Some(until))
                .await
        })
        .await
        .map_err(|_| AccountBootstrapError::SourceDeadline)?
    }

    async fn snapshot_from_config(
        &self,
        config: AccountConfig,
        config_received_at: Timestamp,
        until: Option<Instant>,
    ) -> Result<AccountSnapshot, AccountBootstrapError> {
        // Use the authenticated config observation time, not a cache-hit time.
        // Balance/positions/orders are read afterward; no falsely fresh source receipt.
        let source_received_at = format!("{config_received_at:.3}");
        let permissions = strict_read_only_permissions(&config.perm)?;

        let (balance, positions, pending_orders) = if let Some(until) = until {
            tokio::try_join!(
                self.api
                    .balance_wait(until.saturating_duration_since(Instant::now())),
                self.api
                    .positions_wait(until.saturating_duration_since(Instant::now())),
                self.api.pending_orders_until(until),
            )?
        } else {
            tokio::try_join!(
                self.api.balance(),
                self.api.positions(),
                self.api.pending_orders(),
            )?
        };
        Ok(
            okx_observation::account::account_snapshot_from_rest_bootstrap(
                source_received_at,
                config,
                balance,
                positions,
                pending_orders,
                permissions,
            )?,
        )
    }
}

fn non_empty_owned(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

fn normalize_spot_cash_funds(
    config: SpotCashAccountConfig,
    balance: okx_api::BalanceSnapshot,
    expected_uid: &str,
    currency: &str,
    observed_at_ms: i64,
) -> Result<SpotCashFunds, AccountBootstrapError> {
    use AccountBootstrapError::SpotCashSource;
    let account = config.account;
    strict_read_only_permissions(&account.perm)?;
    if account.uid.is_empty() || okx_api::account_uid_fingerprint(&account.uid) != expected_uid {
        return Err(SpotCashSource("SPOT_CASH_ACCOUNT_IDENTITY_MISMATCH"));
    }
    if account.account_level != "1"
        || config.enable_spot_borrow != Some(false)
        || account.auto_loan == Some(true)
    {
        return Err(SpotCashSource("SPOT_CASH_BORROW_OR_MODE_UNVERIFIED"));
    }
    let fee_currency = match account.fee_type.as_str() {
        "0" => SpotBuyFeeCurrency::Base,
        "1" => SpotBuyFeeCurrency::Quote,
        _ => return Err(SpotCashSource("SPOT_CASH_FEE_CURRENCY_UNKNOWN")),
    };
    let parse = |value: &str| {
        Decimal::from_str_exact(value).map_err(|_| SpotCashSource("SPOT_CASH_DECIMAL_INVALID"))
    };
    let mut currencies = std::collections::BTreeSet::new();
    let mut available_quote = None;
    for detail in balance.details {
        if detail.ccy.is_empty() || !currencies.insert(detail.ccy.clone()) {
            return Err(SpotCashSource("SPOT_CASH_BALANCE_SCOPE_INVALID"));
        }
        if parse(&detail.liabilities)? != Decimal::ZERO {
            return Err(SpotCashSource("SPOT_CASH_LIABILITIES_PRESENT"));
        }
        if detail.ccy == currency {
            let cash = parse(&detail.cash_balance)?;
            let available = parse(&detail.available_balance)?;
            if available < Decimal::ZERO || available > cash {
                return Err(SpotCashSource("SPOT_CASH_AVAILABLE_INVALID"));
            }
            let equity = parse(&detail.equity)?;
            let equity_usd = parse(&detail.equity_usd)?;
            if equity <= Decimal::ZERO || equity_usd <= Decimal::ZERO || equity != cash {
                return Err(SpotCashSource("SPOT_CASH_FX_SOURCE_INVALID"));
            }
            let rate = equity_usd
                .checked_div(equity)
                .ok_or(SpotCashSource("SPOT_CASH_FX_SOURCE_INVALID"))?
                .round_dp_with_strategy(9, rust_decimal::RoundingStrategy::ToPositiveInfinity);
            if rate <= Decimal::ZERO {
                return Err(SpotCashSource("SPOT_CASH_FX_SOURCE_INVALID"));
            }
            available_quote = Some((available, rate));
        }
    }
    let (available_quote, usd_per_quote) =
        available_quote.ok_or(SpotCashSource("SPOT_CASH_BALANCE_MISSING"))?;
    Ok(SpotCashFunds {
        quote_currency: currency.to_owned(),
        available_quote,
        usd_per_quote,
        fee_currency,
        observed_at_ms,
    })
}

fn normalize_fee_schedule(
    instrument_id: &str,
    reference_generation: &str,
    expected_type: &str,
    family: &str,
    expected_group: &str,
    source_received_at: String,
    rows: Vec<FeeRate>,
) -> Result<FeeScheduleSnapshot, FeeScheduleBootstrapError> {
    if expected_type == "SPOT" && (rows.len() != 1 || rows[0].instrument_type != expected_type) {
        return Err(FeeScheduleBootstrapError::ResponseInconsistent(
            "SPOT_FEE_RESPONSE_SCOPE_MISMATCH".to_owned(),
        ));
    }
    let mut matching_rows = rows
        .into_iter()
        .filter(|row| row.instrument_type == expected_type)
        .collect::<Vec<_>>();
    if matching_rows.len() != 1 {
        return Err(FeeScheduleBootstrapError::ResponseInconsistent(format!(
            "expected one fee-rate row for {expected_type}/{family}, found {}",
            matching_rows.len()
        )));
    }
    let row = matching_rows.pop().expect("length checked");
    if row.timestamp_ms.trim().is_empty() {
        return Err(FeeScheduleBootstrapError::ResponseInconsistent(
            "fee-rate row is missing exchange timestamp".to_owned(),
        ));
    }

    let mut groups = row
        .fee_groups
        .into_iter()
        .filter(|group| group.group_id == expected_group)
        .collect::<Vec<_>>();
    if groups.len() != 1 {
        return Err(FeeScheduleBootstrapError::ResponseInconsistent(format!(
            "expected one fee group '{expected_group}', found {}",
            groups.len()
        )));
    }
    let group = groups.pop().expect("length checked");
    if expected_type == "SPOT"
        && [&group.maker, &group.taker].iter().any(|rate| {
            rust_decimal::Decimal::from_str_exact(rate)
                .map_or(true, |value| value.abs() >= rust_decimal::Decimal::ONE)
        })
    {
        return Err(FeeScheduleBootstrapError::ResponseInconsistent(
            "SPOT_FEE_RATE_INVALID".to_owned(),
        ));
    }

    Ok(FeeScheduleSnapshot::from_input(FeeScheduleInput {
        instrument_id: instrument_id.to_owned(),
        reference_generation: reference_generation.to_owned(),
        source_received_at,
        exchange_timestamp_ms: row.timestamp_ms,
        level: row.level,
        maker_rate: group.maker,
        taker_rate: group.taker,
        exact_for_instrument: true,
    })?)
}

fn select_configured_leverage(
    rows: &[LeverageInfo],
    instrument_id: &str,
    margin_mode: &str,
    position_side: &str,
) -> Result<String, ConfiguredLeverageBootstrapError> {
    let matching = rows
        .iter()
        .filter(|row| {
            row.instrument_id == instrument_id
                && row.margin_mode.eq_ignore_ascii_case(margin_mode)
                && row.position_side.eq_ignore_ascii_case(position_side)
        })
        .collect::<Vec<_>>();
    if matching.len() != 1 {
        return Err(ConfiguredLeverageBootstrapError::Ambiguous {
            instrument: instrument_id.to_owned(),
            margin_mode: margin_mode.to_owned(),
            position_side: position_side.to_owned(),
            found: matching.len(),
        });
    }
    let leverage = matching[0].lever.trim();
    if leverage.is_empty() {
        return Err(ConfiguredLeverageBootstrapError::Empty);
    }
    Ok(leverage.to_owned())
}

fn strict_read_only_permissions(value: &str) -> Result<Vec<String>, AccountBootstrapError> {
    let permissions = value
        .split(',')
        .map(str::trim)
        .filter(|permission| !permission.is_empty())
        .collect::<Vec<_>>();

    if permissions.is_empty()
        || permissions
            .iter()
            .any(|permission| *permission != "read_only")
        || permissions.len() != 1
    {
        return Err(AccountBootstrapError::PermissionRejected);
    }

    Ok(vec!["read_only".to_owned()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_api::account::FeeGroup;

    #[test]
    fn cash_spot_balance_rejects_borrowing_debt_and_wrong_account() {
        let config: SpotCashAccountConfig = serde_json::from_str(
            r#"{"acctLv":"1","uid":"cash-user","perm":"read_only","autoLoan":false,
                "enableSpotBorrow":false,"feeType":"0"}"#,
        )
        .unwrap();
        let balance: okx_api::BalanceSnapshot = serde_json::from_str(
            r#"{"details":[{"ccy":"USDT","cashBal":"100","availBal":"80","liab":"0",
                "eq":"100","eqUsd":"101"}]}"#,
        )
        .unwrap();
        let uid = okx_api::account_uid_fingerprint("cash-user");
        let read = |config, balance, uid: &str| {
            normalize_spot_cash_funds(config, balance, uid, "USDT", 1000)
        };
        let funds = read(config.clone(), balance.clone(), &uid).unwrap();
        assert_eq!(funds.available_quote, Decimal::from(80));
        assert_eq!(funds.usd_per_quote, Decimal::new(101, 2));
        assert_eq!(funds.fee_currency, SpotBuyFeeCurrency::Base);
        assert!(read(config.clone(), balance.clone(), "foreign").is_err());
        let mut borrowing = config.clone();
        borrowing.enable_spot_borrow = None;
        assert!(read(borrowing, balance.clone(), &uid).is_err());
        let mut debt = balance.clone();
        debt.details[0].liabilities = "1".into();
        assert!(read(config.clone(), debt, &uid).is_err());
        let mut inconsistent = balance.clone();
        inconsistent.details[0].available_balance = "101".into();
        assert!(read(config.clone(), inconsistent, &uid).is_err());
        let mut bad_fx = balance.clone();
        bad_fx.details[0].equity_usd.clear();
        assert!(read(config.clone(), bad_fx, &uid).is_err());
        let mut quote_fee = config;
        quote_fee.account.fee_type = "1".into();
        assert_eq!(
            read(quote_fee, balance, &uid).unwrap().fee_currency,
            SpotBuyFeeCurrency::Quote
        );
    }

    fn fee_row(groups: Vec<FeeGroup>) -> FeeRate {
        FeeRate {
            level: "Lv1".to_owned(),
            timestamp_ms: "1790539200000".to_owned(),
            instrument_type: "SWAP".to_owned(),
            rule_type: "normal".to_owned(),
            maker: "-0.009".to_owned(),
            taker: "-0.009".to_owned(),
            maker_usdt: String::new(),
            taker_usdt: String::new(),
            fee_groups: groups,
        }
    }

    fn fee_group(id: &str, maker: &str, taker: &str) -> FeeGroup {
        FeeGroup {
            group_id: id.to_owned(),
            maker: maker.to_owned(),
            taker: taker.to_owned(),
            elp_maker: String::new(),
            rpi_maker: String::new(),
        }
    }

    #[test]
    fn spot_fee_uses_pair_group_and_rejects_mixed_or_invalid_response() {
        let row = FeeRate {
            instrument_type: "SPOT".to_owned(),
            ..fee_row(vec![
                fee_group("1", "-0.0008", "-0.001"),
                fee_group("2", "-0.002", "-0.003"),
            ])
        };
        let normalize = |rows| {
            normalize_fee_schedule(
                "BTC-USDT",
                "sha256:reference",
                "SPOT",
                "BTC-USDT",
                "1",
                "2026-09-27T20:00:00.000Z".to_owned(),
                rows,
            )
        };
        let rate = normalize(vec![row.clone()]).unwrap();
        assert_eq!(rate.instrument_id, "BTC-USDT");
        assert_eq!(rate.taker_rate, "-0.001");
        assert!(rate.exact_for_instrument);
        assert!(normalize(vec![row.clone(), fee_row(vec![])]).is_err());
        let mut bad = row.clone();
        bad.fee_groups[0].taker = "NaN".to_owned();
        assert!(normalize(vec![bad]).is_err());
        let mut wrong = row;
        wrong.fee_groups.remove(0);
        assert!(normalize(vec![wrong]).is_err());
    }

    #[test]
    fn exact_fee_schedule_uses_matching_fee_group_not_deprecated_top_level_rate() {
        let result = normalize_fee_schedule(
            "DOGE-USDT-SWAP",
            "sha256:reference",
            "SWAP",
            "DOGE-USDT",
            "4",
            "2026-09-27T20:00:00.000Z".to_owned(),
            vec![fee_row(vec![
                fee_group("4", "-0.0002", "-0.0005"),
                fee_group("5", "-0.0001", "-0.0004"),
            ])],
        )
        .expect("fee schedule");

        assert_eq!(result.instrument_id, "DOGE-USDT-SWAP");
        assert_eq!(result.reference_generation, "sha256:reference");
        assert_eq!(result.exchange_timestamp_ms, "1790539200000");
        assert_eq!(result.level, "Lv1");
        assert_eq!(result.maker_rate, "-0.0002");
        assert_eq!(result.taker_rate, "-0.0005");
        assert!(result.exact_for_instrument);
    }

    #[test]
    fn exact_fee_schedule_fails_when_group_mapping_is_missing_or_ambiguous() {
        let missing = normalize_fee_schedule(
            "DOGE-USDT-SWAP",
            "sha256:reference",
            "SWAP",
            "DOGE-USDT",
            "4",
            "2026-09-27T20:00:00.000Z".to_owned(),
            vec![fee_row(vec![fee_group("5", "-0.0001", "-0.0004")])],
        );
        assert!(matches!(
            missing,
            Err(FeeScheduleBootstrapError::ResponseInconsistent(_))
        ));

        let duplicate = normalize_fee_schedule(
            "DOGE-USDT-SWAP",
            "sha256:reference",
            "SWAP",
            "DOGE-USDT",
            "4",
            "2026-09-27T20:00:00.000Z".to_owned(),
            vec![fee_row(vec![
                fee_group("4", "-0.0002", "-0.0005"),
                fee_group("4", "-0.0003", "-0.0006"),
            ])],
        );
        assert!(matches!(
            duplicate,
            Err(FeeScheduleBootstrapError::ResponseInconsistent(_))
        ));
    }

    #[test]
    fn exact_fee_schedule_requires_one_typed_row_and_exchange_timestamp() {
        let wrong_type = normalize_fee_schedule(
            "DOGE-USDT-SWAP",
            "sha256:reference",
            "SWAP",
            "DOGE-USDT",
            "4",
            "2026-09-27T20:00:00.000Z".to_owned(),
            vec![FeeRate {
                instrument_type: "FUTURES".to_owned(),
                ..fee_row(vec![fee_group("4", "-0.0002", "-0.0005")])
            }],
        );
        assert!(matches!(
            wrong_type,
            Err(FeeScheduleBootstrapError::ResponseInconsistent(_))
        ));

        let missing_timestamp = normalize_fee_schedule(
            "DOGE-USDT-SWAP",
            "sha256:reference",
            "SWAP",
            "DOGE-USDT",
            "4",
            "2026-09-27T20:00:00.000Z".to_owned(),
            vec![FeeRate {
                timestamp_ms: String::new(),
                ..fee_row(vec![fee_group("4", "-0.0002", "-0.0005")])
            }],
        );
        assert!(matches!(
            missing_timestamp,
            Err(FeeScheduleBootstrapError::ResponseInconsistent(_))
        ));
    }

    fn leverage_row(
        instrument_id: &str,
        margin_mode: &str,
        position_side: &str,
        leverage: &str,
    ) -> LeverageInfo {
        LeverageInfo {
            instrument_id: instrument_id.to_owned(),
            margin_mode: margin_mode.to_owned(),
            position_side: position_side.to_owned(),
            lever: leverage.to_owned(),
        }
    }

    #[test]
    fn configured_leverage_requires_exact_instrument_mode_and_position_side() {
        let rows = vec![
            leverage_row("DOGE-USDT-SWAP", "cross", "long", "5"),
            leverage_row("DOGE-USDT-SWAP", "cross", "short", "3"),
        ];
        assert_eq!(
            select_configured_leverage(&rows, "DOGE-USDT-SWAP", "cross", "long")
                .expect("long leverage"),
            "5"
        );
        assert_eq!(
            select_configured_leverage(&rows, "DOGE-USDT-SWAP", "cross", "short")
                .expect("short leverage"),
            "3"
        );
    }

    #[test]
    fn configured_leverage_missing_or_duplicate_side_fails_closed() {
        let missing = vec![leverage_row("DOGE-USDT-SWAP", "cross", "long", "5")];
        assert!(matches!(
            select_configured_leverage(&missing, "DOGE-USDT-SWAP", "cross", "short"),
            Err(ConfiguredLeverageBootstrapError::Ambiguous { found: 0, .. })
        ));

        let duplicate = vec![
            leverage_row("DOGE-USDT-SWAP", "cross", "long", "5"),
            leverage_row("DOGE-USDT-SWAP", "cross", "long", "10"),
        ];
        assert!(matches!(
            select_configured_leverage(&duplicate, "DOGE-USDT-SWAP", "cross", "long"),
            Err(ConfiguredLeverageBootstrapError::Ambiguous { found: 2, .. })
        ));

        let empty = vec![leverage_row("DOGE-USDT-SWAP", "cross", "long", "")];
        assert!(matches!(
            select_configured_leverage(&empty, "DOGE-USDT-SWAP", "cross", "long"),
            Err(ConfiguredLeverageBootstrapError::Empty)
        ));
    }

    #[test]
    fn observer_permission_must_be_exactly_read_only() {
        assert_eq!(
            strict_read_only_permissions("read_only").expect("read only"),
            vec!["read_only".to_owned()]
        );
        assert!(matches!(
            strict_read_only_permissions("read_only,trade"),
            Err(AccountBootstrapError::PermissionRejected)
        ));
        assert!(matches!(
            strict_read_only_permissions("withdraw"),
            Err(AccountBootstrapError::PermissionRejected)
        ));
        assert!(matches!(
            strict_read_only_permissions("read_only,unknown_future_permission"),
            Err(AccountBootstrapError::PermissionRejected)
        ));
        assert!(matches!(
            strict_read_only_permissions(""),
            Err(AccountBootstrapError::PermissionRejected)
        ));
    }
    #[tokio::test]
    async fn observer_config_is_single_flight_per_account() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cache = Arc::new(ObserverConfigCache::default());
        let fetches = Arc::new(AtomicUsize::new(0));
        let mut calls = Vec::new();
        for _ in 0..16 {
            let cache = cache.clone();
            let fetches = fetches.clone();
            calls.push(tokio::spawn(async move {
                cache
                    .read(|| async move {
                        fetches.fetch_add(1, Ordering::SeqCst);
                        tokio::task::yield_now().await;
                        Ok::<_, OkxError>(
                            serde_json::from_value::<AccountConfig>(
                                serde_json::json!({"uid":"observer-1","perm":"read_only"}),
                            )
                            .unwrap(),
                        )
                    })
                    .await
                    .expect("shared config")
            }));
        }
        let mut timestamps = Vec::new();
        for call in calls {
            let (config, received_at) = call.await.expect("join");
            assert_eq!(config.uid, "observer-1");
            timestamps.push(received_at);
        }
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        assert!(timestamps.iter().all(|t| *t == timestamps[0]));
    }

    #[tokio::test]
    async fn ordinary_config_receipt_follows_authentication_response() {
        let cache = ObserverConfigCache::default();
        let completed = Arc::new(std::sync::Mutex::new(None));
        let witnessed = Arc::clone(&completed);
        let (config, received_at) = cache
            .read(|| async move {
                tokio::task::yield_now().await;
                *witnessed.lock().expect("fixture lock") = Some(Timestamp::now());
                Ok::<_, OkxError>(
                    serde_json::from_value::<AccountConfig>(
                        serde_json::json!({"uid":"observer-1","perm":"read_only"}),
                    )
                    .expect("fixture config"),
                )
            })
            .await
            .expect("config response");
        let finished = (*completed.lock().expect("fixture lock")).unwrap();
        assert!(received_at >= finished, "receipt must not predate response");
        assert_eq!(config.uid, "observer-1");
        let (_, cached_receipt) = cache
            .read(|| async { panic!("fresh proof must be reused") })
            .await
            .expect("cached config");
        assert_eq!(cached_receipt, received_at);
    }

    #[tokio::test]
    async fn k4_after_held_bypasses_config_cache_and_never_falls_back() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cache = ObserverConfigCache::default();
        let calls = AtomicUsize::new(0);
        let (first, _) = cache
            .read(|| async {
                calls.fetch_add(1, Ordering::SeqCst);
                serde_json::from_value::<AccountConfig>(
                    serde_json::json!({"uid":"uid-1","perm":"read_only"}),
                )
                .map_err(|e| OkxError::Config(e.to_string()))
            })
            .await
            .unwrap();
        assert_eq!(first.perm, "read_only");
        let (cached, _) = cache
            .read(|| async { panic!("ordinary config must reuse cache") })
            .await
            .unwrap();
        assert_eq!(cached.uid, "uid-1");
        let (after_held, _) = cache
            .read_fresh(|| async {
                calls.fetch_add(1, Ordering::SeqCst);
                serde_json::from_value::<AccountConfig>(
                    serde_json::json!({"uid":"uid-1","perm":"trade"}),
                )
                .map_err(|e| OkxError::Config(e.to_string()))
            })
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(strict_read_only_permissions(&after_held.perm).is_err());
        assert!(
            cache
                .read_fresh(|| async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Err::<AccountConfig, _>(OkxError::Config("venue unavailable".into()))
                })
                .await
                .is_err(),
            "failed post-HELD read must not reuse successful pre-HELD snapshot"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(cache.current.lock().await.is_none());
    }

    #[tokio::test]
    async fn terminal_census_fresh_config_follows_settlement_frontier_without_relabeling_cache() {
        let cache = ObserverConfigCache::default();
        let config: AccountConfig = serde_json::from_value(
            serde_json::json!({"uid":"terminal-observer","perm":"read_only"}),
        )
        .unwrap();
        let settlement_frontier = Timestamp::now();
        // Explicit cache-component input: the config is still within its 2s
        // reuse age but its authentic observation precedes settlement. No
        // persisted finance source or wall-clock value is rewritten.
        let original_time = settlement_frontier
            .checked_sub(jiff::SignedDuration::from_millis(100))
            .unwrap();
        *cache.current.lock().await = Some(ObservedConfig {
            config: config.clone(),
            received_at: original_time,
            sampled_at: Instant::now(),
        });
        let (_, cached_time) = cache
            .read(|| async { panic!("ordinary snapshot uses this still-valid cache") })
            .await
            .unwrap();
        assert_eq!(cached_time, original_time);
        assert!(cached_time < settlement_frontier);
        let (_, fresh_time) = cache
            .read_fresh(|| async { Ok::<_, OkxError>(config) })
            .await
            .unwrap();
        assert!(
            fresh_time >= settlement_frontier,
            "terminal evidence must follow a new authenticated read"
        );
    }

    #[tokio::test]
    async fn observer_config_expiry_refreshes_and_denies_stale_fallback() {
        let cache = ObserverConfigCache::default();
        cache
            .read(|| async {
                Ok::<_, OkxError>(
                    serde_json::from_value::<AccountConfig>(
                        serde_json::json!({"uid":"observer-1","perm":"read_only"}),
                    )
                    .unwrap(),
                )
            })
            .await
            .expect("initial config");
        // Expiry is deterministic; no wall-clock sleeps or loose timing assertions.
        {
            let mut current = cache.current.lock().await;
            current.as_mut().expect("entry").sampled_at = Instant::now() - Duration::from_secs(3);
        }
        assert!(
            cache
                .read(|| async {
                    Err::<AccountConfig, _>(OkxError::Config("authentication unavailable".into()))
                })
                .await
                .is_err()
        );
        assert!(cache.current.lock().await.is_none());
        let (changed, _) = cache
            .read(|| async {
                Ok::<_, OkxError>(
                    serde_json::from_value::<AccountConfig>(
                        serde_json::json!({"uid":"observer-1","perm":"trade"}),
                    )
                    .unwrap(),
                )
            })
            .await
            .expect("changed config");
        assert!(strict_read_only_permissions(&changed.perm).is_err());
    }
}
