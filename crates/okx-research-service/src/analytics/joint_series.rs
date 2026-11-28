//! Research-owned, descriptive two-port study over immutable SPOT OHLCV.
//!
//! The existing Research resource lease and CPU executor own this operation.
//! It never turns aligned prices into a spread, position, portfolio, trade,
//! historical publication claim, or Engine decision.
use super::*;
use okx_strategy_core::{
    joint_series::{ClosedJoinPolicy, ClosedSeries, join_closed_series, paired_return_pearson},
    time_series::ClosedRange,
};
use std::{num::NonZeroU64, sync::atomic::Ordering};

pub(super) const JOINT_RESULT_SCHEMA: &str = "okx.research.joint-series-result/v1";

impl AnalyticsService {
    /// Call only after the ordinary durable Research job acquires its resource
    /// lease. Admission already streamed and verified both artifact trees;
    /// loading repeats the SHA/manifest checks after possible eviction.
    pub(super) async fn execute_joint_analysis(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::JointAnalysis {
            primary,
            secondary,
            join,
            data_mode,
            ..
        } = request
        else {
            return Err("JOINT_REQUEST_KIND_MISMATCH".into());
        };
        if data_mode != ResearchDataMode::Counterfactual {
            return Err("JOINT_HISTORICAL_PUBLICATION_UNVERIFIED".into());
        }
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let first_range = ClosedRange::strict(
                    primary.start_ms,
                    primary.end_ms,
                    primary.timeframe_ms,
                )
                .map_err(|_| "JOINT_PRIMARY_RANGE_INVALID")?;
                let second_range = ClosedRange::strict(
                    secondary.start_ms,
                    secondary.end_ms,
                    secondary.timeframe_ms,
                )
                .map_err(|_| "JOINT_SECONDARY_RANGE_INVALID")?;
                let first = pinned_dataset::load_pinned_dataset(
                    &store,
                    &primary.artifact_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &primary.instrument,
                        timeframe_ms: primary.timeframe_ms,
                        start_ms: primary.start_ms,
                        end_ms: primary.end_ms,
                    },
                )?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let second = pinned_dataset::load_pinned_dataset(
                    &store,
                    &secondary.artifact_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &secondary.instrument,
                        timeframe_ms: secondary.timeframe_ms,
                        start_ms: secondary.start_ms,
                        end_ms: secondary.end_ms,
                    },
                )?;
                if first.bars.len() as u64 != first_range.expected_bars
                    || second.bars.len() as u64 != second_range.expected_bars
                {
                    return Err("JOINT_DATASET_RANGE_MISMATCH".into());
                }
                let first_basis = &first.metadata.economic_basis;
                let second_basis = &second.metadata.economic_basis;
                // Same quote does NOT mean prices of different base assets
                // can be added. This action only aligns two independently
                // typed observations; hedge ratios and FX need later contracts.
                if first_basis["product"] != "spot"
                    || second_basis["product"] != "spot"
                    || first_basis["quote_currency"].as_str().is_none()
                    || first_basis["quote_currency"] != second_basis["quote_currency"]
                    || first_basis["price_unit"] != "quote_currency_per_base_asset"
                    || second_basis["price_unit"] != "quote_currency_per_base_asset"
                {
                    return Err("JOINT_ECONOMIC_BASIS_MISMATCH".into());
                }
                let policy = match join {
                    JointJoinPolicy::ExactClosed => ClosedJoinPolicy::ExactClosed,
                    JointJoinPolicy::LastCompleted { max_age_ms } => {
                        ClosedJoinPolicy::LastCompleted {
                            max_age_ms: NonZeroU64::new(max_age_ms)
                                .ok_or("JOINT_INVALID_MAX_AGE")?,
                        }
                    }
                };
                let closes = second
                    .bars
                    .iter()
                    .map(|bar| Some(bar.close))
                    .collect::<Vec<_>>();
                let projection = join_closed_series(
                    first_range,
                    ClosedSeries {
                        range: second_range,
                        values: &closes,
                    },
                    policy,
                )
                .map_err(str::to_owned)?;
                // Return/return Pearson is dimensionless and meaningful only
                // on the same exact native closed grid. Repeated 1h values on
                // a 5m grid would fabricate samples, so as-of never enters
                // this statistic. The pure Strategy Core owns the arithmetic.
                let pearson = if matches!(join, JointJoinPolicy::ExactClosed)
                    && primary.timeframe_ms == secondary.timeframe_ms
                {
                    let primary_closes = first.bars.iter().map(|bar| bar.close).collect::<Vec<_>>();
                    Some(
                        paired_return_pearson(&primary_closes, &projection.values, 30)
                            .map_err(str::to_owned)?,
                    )
                } else {
                    None
                };
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                // The first bounded page is an inspection sample, not a trade
                // ledger or a claim that every observed time has been exported.
                let sample = first
                    .bars
                    .iter()
                    .take(50)
                    .enumerate()
                    .map(|(index, bar)| {
                        json!({
                            "decision_closed_ms":bar.time + primary.timeframe_ms,
                            "primary_close":bar.close,
                            "secondary_close":projection.values[index],
                            "secondary_unavailable_reason":projection.gaps[index]
                                .map(|gap| gap.reason_code()),
                        })
                    })
                    .collect::<Vec<_>>();
                let page_id = store
                    .publish_evidence(&sample)
                    .map_err(|error| error.to_string())?
                    .0;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let quality = "counterfactual_closed_bar_only_publication_time_unverified";
                let summary = json!({
                    "semantics":"descriptive_two_port_join_no_positions_or_trades",
                    "quality":quality,
                    "availability_proven":false,
                    "paired_observations":projection.coverage.matched,
                    "total_decisions":projection.coverage.decisions,
                    "missing_no_completed":projection.coverage.no_completed,
                    "missing_no_exact":projection.coverage.no_exact,
                    "missing_value":projection.coverage.missing_value,
                    "stale":projection.coverage.stale,
                    "first_unavailable_ms":projection.coverage.first_unavailable_ms,
                    "correlation":pearson.as_ref().and_then(|stat|stat.correlation),
                    "paired_returns":pearson.as_ref().map(|stat|stat.paired_returns),
                    "correlation_reason_code":pearson.as_ref()
                        .and_then(|stat|stat.reason_code)
                        .or_else(||pearson.is_none().then_some("JOINT_CORRELATION_REQUIRES_SAME_TF_EXACT")),
                    "strategy_signal":null,
                    "position_model":null,
                    "trade_count":null,
                    "portfolio_pnl":null,
                });
                let root = json!({
                    "kind":"joint_series",
                    "schema":JOINT_RESULT_SCHEMA,
                    "code_version":"joint-series/1.counterfactual-closed",
                    "quality":quality,
                    "data_mode":"counterfactual",
                    "join":join,
                    "summary":summary,
                    "source_proof":"immutable_sha256_verified_not_publication_time",
                    "publication_time_verified":false,
                    "primary":{
                        "instrument":primary.instrument,
                        "timeframe_ms":primary.timeframe_ms,
                        "start_ms":primary.start_ms,
                        "end_ms":primary.end_ms,
                        "dataset_artifact":&first.metadata.dataset_id,
                        "dataset_hash":&first.metadata.dataset_hash,
                        "economic_basis":first_basis,
                    },
                    "secondary":{
                        "instrument":secondary.instrument,
                        "timeframe_ms":secondary.timeframe_ms,
                        "start_ms":secondary.start_ms,
                        "end_ms":secondary.end_ms,
                        "dataset_artifact":&second.metadata.dataset_id,
                        "dataset_hash":&second.metadata.dataset_hash,
                        "economic_basis":second_basis,
                    },
                    "row_pages":[page_id],
                    "total_rows":sample.len(),
                    "sample_rows":sample.len(),
                    "sample_scope":"first_50_decisions_only",
                    "side_effects":"none",
                });
                Ok(store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())?
                    .0)
            })
            .await
    }
}
