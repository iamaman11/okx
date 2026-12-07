//! Admission estimates for the existing research CPU owner.
//! MiB permits cover input, intermediate, artifact staging and output headroom.
//! These are conservative reservations, NOT observed RSS measurements.
use okx_research_protocol::analytics::ResearchRequest;

pub const MEMORY_TOTAL_MIB: u32 = 4096;
const MIB: u64 = 1024 * 1024;
const ESTIMATED_BYTES_PER_BAR: u64 = 2048;
const ESTIMATED_BYTES_PER_INSTRUMENT: u64 = 16 * MIB;
const ESTIMATED_BYTES_PER_VARIANT: u64 = 64 * 1024;

pub fn estimated_mib(request: &ResearchRequest) -> Result<u32, String> {
    if matches!(
        request,
        ResearchRequest::PinDataset { .. } | ResearchRequest::DatedSource { .. }
    ) {
        // <=8192 closed SPOT candles, one immutable 4096-row page at a time.
        // Uses the existing Research-heavy gate; no extra source/cache owner.
        return Ok(64);
    }
    if let ResearchRequest::EventStudy { dataset, .. } = request {
        let bars = dataset
            .end_ms
            .checked_sub(dataset.start_ms)
            .and_then(|duration| duration.checked_div(dataset.timeframe_ms))
            .ok_or("LIMIT_EXCEEDED:RESEARCH_BARS")?;
        if !(1..=10_000).contains(&bars) {
            return Err("LIMIT_EXCEEDED:RESEARCH_BARS".into());
        }
        return budget_for(1, bars, 1);
    }
    if let ResearchRequest::MultivariateStudy { study, .. } = request {
        study.validate()?;
        let native_bars: u64 = study
            .ports
            .iter()
            .map(|port| (port.dataset.end_ms - port.dataset.start_ms) / port.dataset.timeframe_ms)
            .sum();
        let decision_bars =
            (study.decision_end_ms - study.decision_start_ms) / study.decision_timeframe_ms;
        // Reserve native inputs and every projected port on the common grid.
        // The pure compiler separately enforces aggregate cells and work.
        return budget_for(
            study.ports.len(),
            native_bars
                + study
                    .ports
                    .iter()
                    .map(|port| port.aggregation_output_bars())
                    .sum::<u64>()
                + decision_bars * study.ports.len() as u64,
            1,
        );
    }
    if let ResearchRequest::DatedBacktest { study, .. } = request {
        let bars = study.validate()?;
        let legs = study.dated_legs.len() + study.swap_legs.len() + study.spot_legs.len();
        return budget_for(legs, bars * legs as u64 * 12, 1);
    }
    if let ResearchRequest::MixedBacktest { study, .. } = request {
        let bars = study.validate()?;
        let legs = study.linear.legs.len() + study.spot_legs.len();
        return budget_for(legs, bars * legs as u64 * 12, 1);
    }
    if let ResearchRequest::LinearBacktest { study, .. } = request {
        let bars = study.validate()?;
        return budget_for(study.legs.len(), bars * study.legs.len() as u64 * 8, 1);
    }
    if let ResearchRequest::BasketBacktest { study, .. } = request {
        let bars = study.validate()?;
        return budget_for(study.assets.len(), bars * study.assets.len() as u64 * 8, 1);
    }
    if let ResearchRequest::HypothesisFamily { study, .. } = request {
        study.validate()?;
        let mut total = 0_u32;
        for index in 0..study.members.len() {
            let member = study
                .member_study(index)
                .ok_or("hypothesis_family.members:INVALID_INDEX")?;
            let estimate = estimated_mib(&ResearchRequest::HypothesisStudy {
                idempotency_key: String::new(),
                study: Box::new(member),
                data_mode: okx_research_protocol::analytics::ResearchDataMode::Counterfactual,
            })?;
            total = total
                .checked_add(estimate)
                .filter(|&sum| sum <= MEMORY_TOTAL_MIB)
                .ok_or("LIMIT_EXCEEDED:RESEARCH_MEMORY")?;
        }
        return Ok(total);
    }
    if let ResearchRequest::HypothesisStudy { study, .. } = request {
        use okx_research_protocol::analytics::HypothesisConditionSpec;
        study.validate()?;
        let bars = (study.outcome_dataset.end_ms - study.outcome_dataset.start_ms)
            / study.outcome_dataset.timeframe_ms;
        let condition = match &study.condition {
            HypothesisConditionSpec::Native { .. } => budget_for(1, bars, 1)?,
            HypothesisConditionSpec::Multivariate { study } => {
                let native_bars: u64 = study
                    .ports
                    .iter()
                    .map(|port| {
                        (port.dataset.end_ms - port.dataset.start_ms) / port.dataset.timeframe_ms
                    })
                    .sum();
                budget_for(
                    study.ports.len(),
                    native_bars
                        + study
                            .ports
                            .iter()
                            .map(|port| port.aggregation_output_bars())
                            .sum::<u64>()
                        + bars * study.ports.len() as u64,
                    1,
                )?
            }
        };
        let outcome = budget_for(1, bars * 3, 1)?;
        return condition
            .checked_add(outcome)
            .filter(|total| *total <= MEMORY_TOTAL_MIB)
            .ok_or_else(|| "LIMIT_EXCEEDED:RESEARCH_MEMORY".into());
    }
    // Fixed K9 replay uses the SAME batch admission and CPU ownership as Grid.
    if matches!(request, ResearchRequest::Benchmark { .. }) {
        return Ok(3072);
    }
    if matches!(request, ResearchRequest::GraphGridProof { .. }) {
        // Full-roster verification may reload every immutable leaf and source.
        // Reserve the existing complete shared gate, not a second CPU lane.
        // This is a conservative admission estimate, not an OS hard RSS cap.
        return Ok(MEMORY_TOTAL_MIB);
    }
    if matches!(request, ResearchRequest::GraphGridCostStress { .. }) {
        // One verified pinned source and one transient replay at a time. The
        // derived stress job never retains per-bar equity or trade ledgers.
        // Its native admission independently caps bars, variants and CPU.
        return Ok(1024);
    }
    if matches!(request, ResearchRequest::GraphGridOosCostStress { .. }) {
        // One pinned source, baseline selection check and a single selected
        // graph's compact OOS replay; never retain full equity/trade ledgers.
        return Ok(1024);
    }
    if matches!(
        request,
        ResearchRequest::GraphGridOosTemporalAttribution { .. }
    ) {
        // All case ledgers are transient continuous OOS equity/trades. The
        // native cap bounds their total work, bars and scenario count.
        return Ok(1024);
    }
    if matches!(
        request,
        ResearchRequest::GraphGridOosMultiPeriodRobustness { .. }
    ) {
        // At most eight compact content-addressed reports and their bounded
        // lineage manifests. No candle pages, ledger replay or input cache.
        return Ok(256);
    }
    if matches!(request, ResearchRequest::GraphGridAnchorTransfer { .. }) {
        // One anchor and at most eight target Grid-v2 selection manifests.
        // Each source has <=100 SHA-bound variants; only the frozen anchor
        // variant's leaf is projected, with no candle or ledger replay.
        return Ok(256);
    }
    if let ResearchRequest::PortfolioAnchorTransfer { targets, .. } = request {
        // Transfer fully reexecutes a P1-C1 anchor (up to eight candidates,
        // four folds), then one target graph/ledger and five independent
        // economic scenarios per target. The 4-GiB Research-only shared
        // gate reserves full anchor replay plus accumulated SHA-fold target
        // traces; no separate executor, service or account ledger exists.
        let bars = targets
            .iter()
            .try_fold(0_u64, |sum, target| {
                let count = target
                    .primary
                    .end_ms
                    .checked_sub(target.primary.start_ms)?
                    .checked_div(target.primary.timeframe_ms)?;
                sum.checked_add(count)
            })
            .ok_or("LIMIT_EXCEEDED:PORTFOLIO_ANCHOR_TRANSFER_BARS")?;
        if bars > 4 * 8_192 {
            return Err("LIMIT_EXCEEDED:PORTFOLIO_ANCHOR_TRANSFER_BARS".into());
        }
        return Ok(3072);
    }
    if let ResearchRequest::PortfolioBacktest {
        primary,
        secondary,
        validation:
            Some(okx_research_protocol::analytics::PortfolioValidationSpec::ExpandingWalkForward {
                folds,
                candidates,
                ..
            }),
        ..
    } = request
    {
        let bars = [primary, secondary]
            .into_iter()
            .try_fold(0_u64, |count, port| {
                count.checked_add(
                    port.end_ms
                        .checked_sub(port.start_ms)?
                        .checked_div(port.timeframe_ms)?,
                )
            })
            .ok_or("LIMIT_EXCEEDED:PORTFOLIO_VALIDATION_BARS")?;
        let base = budget_for(2, bars, 1)?;
        // Replays are sequential, but each selected fold's train/OOS,
        // buy/hold, three cost stresses and source/evidence staging remain
        // live until the immutable result is published. Reserve an extra
        // 64 MiB for each variant/fold pair; at the worst accepted 8 x 4
        // this is 2 GiB in our existing shared 4 GiB admission gate.
        let extra = (candidates.len() as u64 + 1)
            .checked_mul(u64::from(*folds))
            .and_then(|count| count.checked_mul(64))
            .ok_or("LIMIT_EXCEEDED:PORTFOLIO_VALIDATION_MEMORY")?;
        let total = u64::from(base)
            .checked_add(extra)
            .ok_or("LIMIT_EXCEEDED:PORTFOLIO_VALIDATION_MEMORY")?;
        if total > MEMORY_TOTAL_MIB as u64 {
            return Err("LIMIT_EXCEEDED:PORTFOLIO_VALIDATION_MEMORY".into());
        }
        return u32::try_from(total)
            .map_err(|_| "LIMIT_EXCEEDED:PORTFOLIO_VALIDATION_MEMORY".into());
    }
    if let ResearchRequest::JointAnalysis {
        primary, secondary, ..
    }
    | ResearchRequest::JointGraphStudy {
        primary, secondary, ..
    }
    | ResearchRequest::PortfolioBacktest {
        primary, secondary, ..
    }
    | ResearchRequest::JointGatePortfolioBacktest {
        primary, secondary, ..
    }
    | ResearchRequest::PairResidualStudy {
        primary, secondary, ..
    } = request
    {
        // Two individually verified immutable ports share the same memory
        // budget and heavy/CPU resource gates as every other Research job.
        let bars = [primary, secondary]
            .into_iter()
            .try_fold(0_u64, |count, port| {
                count.checked_add(
                    port.end_ms
                        .checked_sub(port.start_ms)?
                        .checked_div(port.timeframe_ms)?,
                )
            })
            .ok_or("LIMIT_EXCEEDED:RESEARCH_BARS")?;
        return budget_for(2, bars, 1);
    }
    let (instruments, start_ms, end_ms, timeframe_ms, variant_count) = match request {
        ResearchRequest::Backtest {
            instruments,
            start_ms,
            end_ms,
            timeframe_ms,
            ..
        } => (instruments.len(), *start_ms, *end_ms, *timeframe_ms, 1),
        ResearchRequest::GraphBacktest {
            instruments,
            start_ms,
            end_ms,
            timeframe_ms,
            ..
        } => (instruments.len(), *start_ms, *end_ms, *timeframe_ms, 1),
        ResearchRequest::Grid {
            instruments,
            start_ms,
            end_ms,
            timeframe_ms,
            variants,
            ..
        } => (
            instruments.len(),
            *start_ms,
            *end_ms,
            *timeframe_ms,
            variants.len(),
        ),
        ResearchRequest::GraphGrid {
            instruments,
            start_ms,
            end_ms,
            timeframe_ms,
            variants,
            graph_signal,
            ..
        } => {
            if instruments.len() != 1 || !(1..=100).contains(&variants.len()) {
                return Err("LIMIT_EXCEEDED:GRAPH_GRID_VARIANTS".into());
            }
            let bars = end_ms
                .checked_sub(*start_ms)
                .and_then(|interval| interval.checked_div(*timeframe_ms))
                .ok_or("LIMIT_EXCEEDED:GRAPH_GRID_RANGE")?;
            if bars == 0 || bars > 1_000_000 {
                return Err("LIMIT_EXCEEDED:RESEARCH_BARS".into());
            }
            // Current grid core retains all candidate replay results until
            // immutable publication. Reserve conservative aggregate replay
            // and equity/trade headroom, not just one source-series buffer.
            // Reuse the same typed compiler/work count as execution.
            let admission =
                okx_research::graph_grid::preflight_graph_grid(graph_signal, variants, bars)?;
            let aggregate_mib = admission
                .declared_cells()
                .checked_mul(256)
                .ok_or("LIMIT_EXCEEDED:RESEARCH_MEMORY")?
                .div_ceil(MIB);
            let base = budget_for(1, bars, 1)? as u64;
            let total = base
                .checked_add(aggregate_mib)
                .ok_or("LIMIT_EXCEEDED:RESEARCH_MEMORY")?;
            if total > MEMORY_TOTAL_MIB as u64 {
                return Err("LIMIT_EXCEEDED:RESEARCH_MEMORY".into());
            }
            return u32::try_from(total).map_err(|_| "LIMIT_EXCEEDED:RESEARCH_MEMORY".into());
        }
        _ => return Err("RESOURCE_BUDGET_NOT_RESEARCH_JOB".into()),
    };
    if timeframe_ms == 0 || end_ms <= start_ms {
        return Err("LIMIT_EXCEEDED:RESEARCH_REQUEST".into());
    }
    let bars = (end_ms - start_ms)
        .div_ceil(timeframe_ms)
        .checked_mul(instruments as u64)
        .ok_or("LIMIT_EXCEEDED:RESEARCH_BARS")?;
    budget_for(instruments, bars, variant_count)
}

fn budget_for(instruments: usize, bars: u64, variant_count: usize) -> Result<u32, String> {
    if instruments == 0 || instruments > 8 || variant_count == 0 || variant_count > 64 {
        return Err("LIMIT_EXCEEDED:RESEARCH_REQUEST".into());
    }
    if bars > 1_000_000 {
        return Err("LIMIT_EXCEEDED:RESEARCH_BARS".into());
    }
    let bytes = bars
        .checked_mul(ESTIMATED_BYTES_PER_BAR)
        .and_then(|n| n.checked_add(instruments as u64 * ESTIMATED_BYTES_PER_INSTRUMENT))
        .and_then(|n| {
            n.checked_add(instruments as u64 * variant_count as u64 * ESTIMATED_BYTES_PER_VARIANT)
        })
        .ok_or("LIMIT_EXCEEDED:RESEARCH_MEMORY")?;
    let mib = bytes.div_ceil(MIB).max(1);
    if mib > MEMORY_TOTAL_MIB as u64 {
        return Err("LIMIT_EXCEEDED:RESEARCH_MEMORY".into());
    }
    u32::try_from(mib).map_err(|_| "LIMIT_EXCEEDED:RESEARCH_MEMORY".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_research_protocol::analytics::*;
    use okx_research_protocol::strategy_contract::GraphSignalSpec;
    use serde_json::json;
    fn job(instruments: usize, bars: u64, variants: usize) -> ResearchRequest {
        ResearchRequest::Grid {
            idempotency_key: "k9-test".into(),
            instruments: (0..instruments).map(|i| format!("TEST-{i}")).collect(),
            timeframe_ms: 60_000,
            start_ms: 60_000,
            end_ms: 60_000 * (bars + 1),
            strategy_id: "ema_cross_v1".into(),
            variants: (0..variants)
                .map(|i| {
                    EmaParameters {
                        fast: 2 + i,
                        slow: 90 + i,
                    }
                    .into()
                })
                .collect(),
            costs: ResearchCosts {
                maker_fee_bps: 0.0,
                taker_fee_bps: 5.0,
                slippage_bps: 2.0,
                funding_mode: FundingMode::ZeroAssumption,
            },
            data_mode: ResearchDataMode::Counterfactual,
            seed: 448,
        }
    }
    #[test]
    fn k9_fixed_eight_instruments_sixty_four_variants_admitted_before_data_loading() {
        let request = job(8, 125_000, 64);
        assert!(request.valid());
        let budget = estimated_mib(&request).unwrap();
        assert!(budget > 2000 && budget < MEMORY_TOTAL_MIB);
        assert!(budget.saturating_mul(2) > MEMORY_TOTAL_MIB);
        assert_eq!(estimated_mib(&request).unwrap(), budget);
    }
    #[test]
    fn k9_rejects_oversized_input_without_allocating_source_bars() {
        let request = job(8, 125_001, 64);
        assert_eq!(
            estimated_mib(&request).unwrap_err(),
            "LIMIT_EXCEEDED:RESEARCH_BARS"
        );
        let request = job(8, 125_000, 65);
        assert_eq!(
            estimated_mib(&request).unwrap_err(),
            "LIMIT_EXCEEDED:RESEARCH_REQUEST"
        );
    }
    #[test]
    fn joint_pinned_ports_use_same_bounded_resource_gate() {
        let port = JointPinnedPort {
            instrument: "ETH-USDT".into(),
            timeframe_ms: 60_000,
            start_ms: 0,
            end_ms: 30_000 * 60_000,
            artifact_id: format!("sha256:{}", "a".repeat(64)),
        };
        let request = ResearchRequest::JointAnalysis {
            idempotency_key: "joint-budget".into(),
            primary: port.clone(),
            secondary: JointPinnedPort {
                instrument: "BTC-USDT".into(),
                ..port
            },
            join: JointJoinPolicy::ExactClosed,
            data_mode: ResearchDataMode::Counterfactual,
        };
        assert!(request.valid());
        let estimate = estimated_mib(&request).unwrap();
        assert!((64..=MEMORY_TOTAL_MIB).contains(&estimate));
    }
    #[test]
    fn portfolio_validation_reserves_all_fold_candidate_retained_ledgers() {
        let port = JointPinnedPort {
            instrument: "BTC-USDT".into(),
            timeframe_ms: 60_000,
            start_ms: 0,
            end_ms: 7800 * 60_000,
            artifact_id: format!("sha256:{}", "a".repeat(64)),
        };
        let graph: GraphSignalSpec = serde_json::from_value(json!({
            "version":"okx.graph-signal/v1",
            "graph":{
                "version":"okx.market.composition/v1",
                "steps":[{"id":"up","op":"greater_than","input":"close","threshold":0.0}],
                "result_steps":["up"]
            },
            "signal_step":"up","target_if_true":1,"target_if_false":0,
            "missing":"hold"
        }))
        .unwrap();
        let weights = PortfolioSignalWeights {
            on_true_bps: 5000,
            on_false_bps: 0,
        };
        let mut request = ResearchRequest::PortfolioBacktest {
            idempotency_key: "p1c1-budget".into(),
            primary: port.clone(),
            secondary: JointPinnedPort {
                instrument: "ETH-USDT".into(),
                artifact_id: format!("sha256:{}", "b".repeat(64)),
                ..port
            },
            primary_graph: Box::new(graph.clone()),
            secondary_graph: Box::new(graph),
            primary_weights: weights,
            secondary_weights: weights,
            rules: PortfolioExecutionRules {
                primary_lot_size: "0.0001".into(),
                secondary_lot_size: "0.0001".into(),
                min_notional_quote: "1".into(),
            },
            costs: ResearchCosts {
                maker_fee_bps: 0.0,
                taker_fee_bps: 5.0,
                slippage_bps: 2.0,
                funding_mode: FundingMode::ZeroAssumption,
            },
            data_mode: ResearchDataMode::Counterfactual,
            validation: None,
        };
        let old_mib = estimated_mib(&request).unwrap();
        if let ResearchRequest::PortfolioBacktest { validation, .. } = &mut request {
            *validation = Some(PortfolioValidationSpec::ExpandingWalkForward {
                train_fraction_bps: 7000,
                folds: 4,
                candidates: (0..7)
                    .map(|index| PortfolioWeightCandidate {
                        id: format!("alternative_{index}"),
                        primary_weights: PortfolioSignalWeights {
                            on_true_bps: 3000 + index * 100,
                            on_false_bps: 0,
                        },
                        secondary_weights: PortfolioSignalWeights {
                            on_true_bps: 3000,
                            on_false_bps: 0,
                        },
                    })
                    .collect(),
            });
        }
        assert!(request.valid());
        let new_mib = estimated_mib(&request).unwrap();
        assert!(new_mib > old_mib + 2000);
        assert!(new_mib <= MEMORY_TOTAL_MIB);
    }
    #[test]
    fn t10_breakout_grid_reuses_existing_pre_source_resource_fences() {
        let mut request = job(8, 125_000, 64);
        if let ResearchRequest::Grid {
            strategy_id,
            variants,
            ..
        } = &mut request
        {
            *strategy_id = "close_breakout_v1".into();
            *variants = (2..66)
                .map(|lookback| BreakoutParameters { lookback }.into())
                .collect();
        }
        assert!(request.valid());
        let admitted_mib = estimated_mib(&request).unwrap();
        assert!(admitted_mib <= MEMORY_TOTAL_MIB);

        if let ResearchRequest::Grid { end_ms, .. } = &mut request {
            *end_ms += 60_000;
        }
        assert!(!request.valid());
        assert_eq!(
            estimated_mib(&request).unwrap_err(),
            "LIMIT_EXCEEDED:RESEARCH_BARS"
        );
        if let ResearchRequest::Grid {
            end_ms,
            instruments,
            ..
        } = &mut request
        {
            *end_ms -= 60_000;
            instruments.push("TEST-8".into());
        }
        assert!(!request.valid());
        assert_eq!(
            estimated_mib(&request).unwrap_err(),
            "LIMIT_EXCEEDED:RESEARCH_REQUEST"
        );
        if let ResearchRequest::Grid {
            instruments,
            variants,
            ..
        } = &mut request
        {
            instruments.pop();
            variants.push(BreakoutParameters { lookback: 66 }.into());
        }
        assert!(!request.valid());
        assert_eq!(
            estimated_mib(&request).unwrap_err(),
            "LIMIT_EXCEEDED:RESEARCH_REQUEST"
        );
    }
    #[tokio::test]
    async fn k9_shared_four_gib_memory_permits_not_released_until_task_exits() {
        let request = job(8, 125_000, 64);
        let permits = estimated_mib(&request).unwrap();
        let pool = std::sync::Arc::new(tokio::sync::Semaphore::new(MEMORY_TOTAL_MIB as usize));
        let held = pool.clone().acquire_many_owned(permits).await.unwrap();
        assert!(pool.clone().try_acquire_many_owned(permits).is_err());
        drop(held);
        assert!(pool.clone().try_acquire_many_owned(permits).is_ok());
    }
}
