//! Research-owned, descriptive two-port study over immutable SPOT OHLCV.
//!
//! The existing Research resource lease and CPU executor own this operation.
//! It never turns aligned prices into a spread, position, portfolio, trade,
//! historical publication claim, or Engine decision.
use super::{joint_contracts::*, pair_sources::PinnedPortEvidence, *};
use okx_strategy_core::joint_series::{
    ClosedJoinPolicy, ClosedSeries, join_closed_series, paired_return_pearson,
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
                let checked = pair_sources::load_pinned_spot_pair(
                    &store,
                    &primary,
                    &secondary,
                    cancelled,
                    pair_sources::PairStudyKind::Joint,
                )?;
                let first_range = checked.primary_range;
                let second_range = checked.secondary_range;
                let first = checked.primary;
                let second = checked.secondary;
                // Same quote does NOT mean prices of different base assets
                // can be added. This action only aligns two independently
                // typed observations; hedge ratios and FX need later contracts.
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
                    .take(SAMPLE_LIMIT)
                    .enumerate()
                    .map(|(index, bar)| JointSeriesRow {
                        decision_closed_ms: bar.time + primary.timeframe_ms,
                        primary_close: bar.close,
                        secondary_close: projection.values[index],
                        secondary_unavailable_reason: projection.gaps[index].map(JointGap::from),
                    })
                    .collect::<Vec<_>>();
                let page_id = store
                    .publish_evidence(&sample)
                    .map_err(|error| error.to_string())?
                    .0;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let summary = JointSeriesSummary {
                    semantics: SERIES_SEMANTICS.into(),
                    quality: SERIES_QUALITY.into(),
                    availability_proven: false,
                    total_decisions: projection.coverage.decisions,
                    paired_observations: projection.coverage.matched,
                    missing_no_completed: projection.coverage.no_completed,
                    missing_no_exact: projection.coverage.no_exact,
                    missing_value: projection.coverage.missing_value,
                    stale: projection.coverage.stale,
                    first_unavailable_ms: projection.coverage.first_unavailable_ms,
                    correlation: pearson.as_ref().and_then(|stat| stat.correlation),
                    paired_returns: pearson.as_ref().map(|stat| stat.paired_returns),
                    correlation_reason_code: pearson
                        .as_ref()
                        .and_then(|stat| stat.reason_code)
                        .or_else(|| {
                            pearson
                                .is_none()
                                .then_some("JOINT_CORRELATION_REQUIRES_SAME_TF_EXACT")
                        })
                        .map(CorrelationReason::try_from)
                        .transpose()?,
                    strategy_signal: (),
                    position_model: (),
                    trade_count: (),
                    portfolio_pnl: (),
                };
                let root = JointSeriesManifest {
                    kind: "joint_series".into(),
                    schema: JOINT_RESULT_SCHEMA.into(),
                    code_version: "joint-series/1.counterfactual-closed".into(),
                    quality: SERIES_QUALITY.into(),
                    data_mode,
                    join,
                    summary,
                    source_proof: SOURCE_PROOF.into(),
                    publication_time_verified: false,
                    primary: PinnedPortEvidence::new(&primary, &first)?,
                    secondary: PinnedPortEvidence::new(&secondary, &second)?,
                    row_pages: [ArtifactId::try_from(page_id).map_err(|error| error.to_string())?],
                    total_rows: sample.len(),
                    sample_rows: sample.len(),
                    sample_scope: SAMPLE_SCOPE.into(),
                    side_effects: "none".into(),
                };
                root.validate()?;
                Ok(store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())?
                    .0)
            })
            .await
    }
}
