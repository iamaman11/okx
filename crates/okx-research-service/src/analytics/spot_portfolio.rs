//! P1-B1: two SHA-bound SPOT sources into one counterfactual cash account.
//! This service cannot call Engine, exchange execution or account storage.
use super::{
    pair_sources::{self, PairStudyKind},
    *,
};
use okx_research::spot_portfolio::{self as ledger, SpotPortfolioSpec, TargetExposure};
use std::sync::atomic::Ordering;

pub(super) const RESULT_SCHEMA: &str = "okx.research.two-spot-portfolio-result/v1";

impl AnalyticsService {
    pub(super) async fn execute_spot_portfolio_backtest(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::SpotPortfolioBacktest {
            primary,
            secondary,
            initial_cash_exact,
            taker_fee_bps,
            slippage_bps,
            targets,
            data_mode,
            ..
        } = request
        else {
            return Err("PORTFOLIO_REQUEST_KIND_MISMATCH".into());
        };
        if data_mode != ResearchDataMode::Counterfactual {
            return Err("PORTFOLIO_HISTORICAL_PUBLICATION_UNVERIFIED".into());
        }
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                let pair = pair_sources::load_pinned_spot_pair(
                    &store,
                    &primary,
                    &secondary,
                    cancelled,
                    PairStudyKind::SpotPortfolio,
                )?;
                let spec = SpotPortfolioSpec {
                    primary_instrument: primary.instrument.clone(),
                    secondary_instrument: secondary.instrument.clone(),
                    timeframe_ms: primary.timeframe_ms,
                    initial_cash_exact,
                    taker_fee_bps,
                    slippage_bps,
                    targets: targets
                        .into_iter()
                        .map(|target| TargetExposure {
                            decision_ms: target.decision_ms,
                            primary_bps: target.primary_bps,
                            secondary_bps: target.secondary_bps,
                        })
                        .collect(),
                };
                let evaluated =
                    ledger::replay(&pair.primary.bars, &pair.secondary.bars, &spec, cancelled)?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let (equity_artifact, _) = store
                    .publish_evidence(&evaluated.equity)
                    .map_err(|error| error.to_string())?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let (fills_artifact, _) = store
                    .publish_evidence(&evaluated.fills)
                    .map_err(|error| error.to_string())?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let root = json!({
                    "kind":"spot_portfolio_backtest",
                    "schema":RESULT_SCHEMA,
                    "ledger_schema":ledger::SPOT_PORTFOLIO_VERSION,
                    "quality":"counterfactual_next_open_no_publication_time_proof",
                    "data_mode":"counterfactual",
                    "source_proof":"immutable_sha256_verified_not_publication_time",
                    "publication_time_verified":false,
                    "semantic_reexecution_verified":false,
                    "historical_publication_verified":false,
                    "trading_authority":false,
                    "side_effects":"none",
                    "join":"exact_closed",
                    "spec":spec,
                    "summary":{
                        "quote_currency":evaluated.quote_currency,
                        "initial_cash_exact":evaluated.initial_cash_exact,
                        "ending_equity_exact":evaluated.ending_equity_exact,
                        "net_pnl_exact":evaluated.net_pnl_exact,
                        "price_pnl_exact":evaluated.price_pnl_exact,
                        "fees_exact":evaluated.fees_exact,
                        "slippage_cost_exact":evaluated.slippage_cost_exact,
                        "max_reconciliation_dust_exact":evaluated.max_reconciliation_dust_exact,
                        "max_drawdown_fraction_exact":evaluated.max_drawdown_fraction_exact,
                        "cash_conservation_verified":evaluated.cash_conservation_verified,
                        "bounded_cash_fills":evaluated.bounded_cash_fills,
                        "historical_publication_verified":false,
                        "trading_authority":false,
                    },
                    "primary":{
                        "instrument":primary.instrument,
                        "timeframe_ms":primary.timeframe_ms,
                        "start_ms":primary.start_ms,
                        "end_ms":primary.end_ms,
                        "dataset_artifact":pair.primary.metadata.dataset_id,
                        "dataset_hash":pair.primary.metadata.dataset_hash,
                        "economic_basis":pair.primary.metadata.economic_basis,
                    },
                    "secondary":{
                        "instrument":secondary.instrument,
                        "timeframe_ms":secondary.timeframe_ms,
                        "start_ms":secondary.start_ms,
                        "end_ms":secondary.end_ms,
                        "dataset_artifact":pair.secondary.metadata.dataset_id,
                        "dataset_hash":pair.secondary.metadata.dataset_hash,
                        "economic_basis":pair.secondary.metadata.economic_basis,
                    },
                    "equity_artifact":equity_artifact,
                    "fills_artifact":fills_artifact,
                    "total_marks":evaluated.equity.len(),
                    "total_fills":evaluated.fills.len(),
                });
                Ok(store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())?
                    .0)
            })
            .await
    }
}
