use super::*;
use tracing::Instrument;

// A batch consists of independent counterfactual replays. Only net PnL in
// exactly the same quote currency may be added; Sharpe, drawdown, equity and
// cross-currency totals have no defensible aggregate without synchronized
// positions, historical conversion and an explicit portfolio model.
fn independent_replay_currency_totals(rows: &[Value]) -> Result<Value, String> {
    let mut values = Vec::new();
    let mut cashflows = Vec::new();
    for row in rows {
        if row["state"] != "completed" {
            continue;
        }
        let currency = row["quote_currency"]
            .as_str()
            .ok_or("REPLAY_CURRENCY_MISSING")?;
        let pnl = row["summary"]["pnl_exact"]
            .as_str()
            .ok_or("REPLAY_EXACT_PNL_MISSING")?;
        values.push(okx_research::economics::QuoteAmount::parse_exact(
            currency, pnl,
        )?);
        if let Some(audit) = row.get("economic_audit").filter(|value| !value.is_null()) {
            let amount = |field: &str| -> Result<okx_research::economics::QuoteAmount, String> {
                okx_research::economics::QuoteAmount::parse_exact(
                    currency,
                    audit[field]
                        .as_str()
                        .ok_or("REPLAY_ECONOMIC_AUDIT_INCOMPLETE")?,
                )
            };
            if audit["settlement_currency"] != currency || audit["net_exact"] != pnl {
                return Err("REPLAY_ECONOMIC_AUDIT_MISMATCH".into());
            }
            let flow = okx_research::economics::SettlementCashflow::checked(
                amount("gross_exact")?,
                amount("fees_exact")?,
                amount("funding_cost_exact")?,
                amount("net_exact")?,
            )?;
            if amount("funding_income_exact")?.value
                != rust_decimal::Decimal::ZERO
                    .checked_sub(flow.funding().value)
                    .ok_or("MONEY_OVERFLOW")?
            {
                return Err("REPLAY_ECONOMIC_AUDIT_FUNDING_SIGN_MISMATCH".into());
            }
            cashflows.push(flow);
        }
    }
    let grouped = okx_research::economics::group_quote_by_currency(&values)?;
    let currencies = grouped
        .iter()
        .map(|total| {
            json!({
                "currency":total.currency,
                "net_pnl_exact":total.amount.normalize().to_string(),
                "independent_replay_count":total.contributors
            })
        })
        .collect::<Vec<_>>();
    let complete_audit = cashflows.len() == values.len() && !values.is_empty();
    let flows = if complete_audit {
        Some(
            okx_research::economics::group_settlement_cashflows(&cashflows)?
                .into_iter()
                .map(|total| {
                    json!({
                        "currency":total.currency,"contributors":total.contributors,
                        "gross_exact":total.gross.normalize().to_string(),
                        "fees_exact":total.fees.normalize().to_string(),
                        "funding_cost_exact":total.funding.normalize().to_string(),
                        "net_exact":total.net.normalize().to_string()
                    })
                })
                .collect::<Vec<_>>(),
        )
    } else {
        None
    };
    Ok(json!({
        "basis":"independent_counterfactual_replay_net_pnl",
        "by_quote_currency":currencies,
        "cashflow_by_settlement_currency":flows,
        "cashflow_quality":if complete_audit{"reconciled_from_replay_ledger"}else{"legacy_or_incomplete_audit"},
        "completed_contributors":values.len(),
        "fx_conversion":"not_performed",
        "cross_currency_total":null,
        "portfolio_sharpe":null,
        "portfolio_drawdown":null,
        "portfolio_risk_reason":"JOINT_VALUATION_AND_FX_NOT_AVAILABLE"
    }))
}

fn research_job_versions(request: &ResearchRequest) -> (&'static str, &'static str) {
    match request {
        ResearchRequest::PinDataset { .. } => (
            "analytics/684.p1c3.spot-pinned-source-v1",
            "analytics/semantic/684.p1c3.closed-public-ohlcv-v1",
        ),
        ResearchRequest::PairResidualStudy {
            model: PairResidualModel::FixedReturnBeta { .. },
            ..
        } => (
            "analytics/684.p1a3.fixed-return-beta-v1",
            "analytics/semantic/684.p1a3.fixed-return-beta-v1",
        ),
        ResearchRequest::PairResidualStudy {
            model: PairResidualModel::TrainPrefixReturnOlsV1 { .. },
            ..
        } => (
            "analytics/684.p1a3b.train-prefix-return-ols-v1",
            "analytics/semantic/684.p1a3b.frozen-train-prefix-return-ols-v1",
        ),
        ResearchRequest::PairResidualStudy {
            model: PairResidualModel::TrainPrefixReturnOlsDiagnosticsV1 { .. },
            ..
        } => (
            "analytics/684.p1a3c.train-prefix-oos-applicability-v1",
            "analytics/semantic/684.p1a3c.causal-oos-train-mean-baseline-v1",
        ),
        ResearchRequest::PairResidualStudy {
            model: PairResidualModel::ExpandingWalkForwardReturnOlsV1 { .. },
            ..
        } => (
            "analytics/684.p1a3c2.expanding-return-ols-v1",
            "analytics/semantic/684.p1a3c2.causal-native-grid-walk-forward-v1",
        ),
        ResearchRequest::PairResidualStudy {
            model: PairResidualModel::SensitivityWalkForwardV1 { .. },
            ..
        } => (
            "analytics/684.p1a3c3.sensitivity-grid-v1",
            "analytics/semantic/684.p1a3c3.independent-unranked-walk-forward-v1",
        ),
        ResearchRequest::PairResidualStudy {
            model: PairResidualModel::LaggedReturnOlsV1 { .. },
            ..
        } => (
            "analytics/684.p1a3c3.lagged-return-ols-v1",
            "analytics/semantic/684.p1a3c3.prior-closed-bar-frozen-train-ols-v1",
        ),
        ResearchRequest::JointGraphStudy { .. } => (
            "analytics/684.p1a2.two-native-graph-v1",
            "analytics/semantic/684.p1a2.two-native-graph-v1",
        ),
        ResearchRequest::JointGatePortfolioBacktest { .. } => (
            "analytics/684.p1d1.joint-gate-spot-portfolio-v1",
            "analytics/semantic/684.p1d1.strict-null-joint-gate-shared-cash-next-open-v1",
        ),
        ResearchRequest::PortfolioBacktest {
            validation: Some(_),
            ..
        } => (
            "analytics/684.p1c1.spot-portfolio-validation-v1",
            "analytics/semantic/684.p1c1.frozen-train-selection-multifold-stress-v1",
        ),
        ResearchRequest::PortfolioBacktest { .. } => (
            "analytics/684.p1b1.spot-portfolio-v1",
            "analytics/semantic/684.p1b1.shared-cash-next-open-oos-v1",
        ),
        ResearchRequest::PortfolioAnchorTransfer { .. } => (
            "analytics/684.p1c2.spot-portfolio-anchor-transfer-v1",
            "analytics/semantic/684.p1c2.frozen-anchor-native-target-replay-v1",
        ),
        ResearchRequest::JointAnalysis { .. } => (
            "analytics/684.p1a1.joint-pinned-v1",
            "analytics/semantic/684.p1a1.joint-pinned-v1",
        ),
        ResearchRequest::GraphBacktest {
            input: GraphBacktestInput::PinnedDataset { .. },
            ..
        } => (
            "analytics/518.9.graph-pinned-v1",
            "analytics/semantic/518.9.graph-pinned-v1",
        ),
        ResearchRequest::GraphBacktest { .. } => (
            "analytics/518.8.graph-single-oos-v1",
            "analytics/semantic/518.8.graph-single-oos-v1",
        ),
        ResearchRequest::GraphGrid { .. } => (
            "analytics/537.graph-grid-train-selection-v2",
            "analytics/semantic/537.graph-grid-common-train-only-v2",
        ),
        ResearchRequest::GraphGridCostStress { .. } => (
            "analytics/537.graph-grid-cost-stress-v1",
            "analytics/semantic/537.graph-grid-cost-stress-train-only-v1",
        ),
        ResearchRequest::GraphGridOosCostStress { .. } => (
            "analytics/537.graph-grid-oos-cost-stress-v1",
            "analytics/semantic/537.graph-grid-oos-cost-stress-frozen-winner-v1",
        ),
        ResearchRequest::GraphGridOosTemporalAttribution { .. } => (
            "analytics/537.graph-grid-oos-temporal-attribution-v1",
            "analytics/semantic/537.graph-grid-oos-temporal-continuous-ledger-v1",
        ),
        ResearchRequest::GraphGridOosMultiPeriodRobustness { .. } => (
            "analytics/537.graph-grid-oos-multi-period-v1",
            "analytics/semantic/537.graph-grid-oos-disjoint-equal-horizon-descriptive-v1",
        ),
        ResearchRequest::GraphGridAnchorTransfer { .. } => (
            "analytics/537.graph-grid-anchor-transfer-v1",
            "analytics/semantic/537.graph-grid-fixed-anchor-cross-period-v1",
        ),
        ResearchRequest::Backtest { .. } | ResearchRequest::Grid { .. } => (
            "analytics/518.6.lossless-float-replay-inputs-v1",
            "analytics/semantic/518.6.lossless-float-replay-inputs-v1",
        ),
        ResearchRequest::Benchmark { .. } => (
            "analytics/518.5.resource-lease-rss-v1",
            "analytics/semantic/518.5.resource-lease-rss-v1",
        ),
        _ => ("analytics/448.1", "analytics/semantic/v1"),
    }
}

enum NamedHistoricalJob {
    Backtest(named_graph::NamedJobInput),
    Grid(named_graph::NamedGridJobInput),
    Portfolio(Box<named_portfolio::NamedPortfolioJobInput>),
}

impl AnalyticsService {
    pub(super) async fn submit(&self, request: ResearchRequest) -> Result<Value, String> {
        self.submit_with_named(request, None).await
    }

    /// Native service entry for the future typed Research wire adapter. The
    /// job catalog, resource gate, cancellation and result path are shared.
    pub async fn submit_pinned_named_graph(
        &self,
        idempotency_key: String,
        request: named_graph::PinnedNamedGraphBacktestSpec,
    ) -> Result<Value, String> {
        let (execution, named) = self
            .cpu
            .run(Default::default(), move |_| {
                named_graph::prepare_job_input(idempotency_key, request)
            })
            .await?;
        self.submit_with_named(execution, Some(NamedHistoricalJob::Backtest(named)))
            .await
    }

    pub async fn submit_pinned_named_grid(
        &self,
        idempotency_key: String,
        request: named_graph::PinnedNamedGraphGridSpec,
    ) -> Result<Value, String> {
        let (execution, named) = self
            .cpu
            .run(Default::default(), move |_| {
                named_graph::prepare_grid_job_input(idempotency_key, request)
            })
            .await?;
        self.submit_with_named(execution, Some(NamedHistoricalJob::Grid(named)))
            .await
    }

    pub async fn submit_pinned_named_portfolio(
        &self,
        idempotency_key: String,
        request: named_portfolio::PinnedNamedPortfolioSpec,
    ) -> Result<Value, String> {
        let (execution, named) = self
            .cpu
            .run(Default::default(), move |_| {
                named_portfolio::prepare_job_input(idempotency_key, request)
            })
            .await?;
        self.submit_with_named(
            execution,
            Some(NamedHistoricalJob::Portfolio(Box::new(named))),
        )
        .await
    }

    async fn submit_with_named(
        &self,
        request: ResearchRequest,
        named: Option<NamedHistoricalJob>,
    ) -> Result<Value, String> {
        // An unavailable data mode must fail before durable admission, resource
        // reservations or public market reads for every executable research kind.
        if matches!(
            &request,
            ResearchRequest::Backtest {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::Grid {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::GraphBacktest {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::GraphGrid {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::JointAnalysis {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::JointGraphStudy {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::JointGatePortfolioBacktest {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::PortfolioBacktest {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::PairResidualStudy {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            }
        ) {
            return Err("HISTORICAL_RULES_AND_FEES_UNAVAILABLE".into());
        }
        // A graph that cannot execute must not create a durable job or fetch
        // venue data. The same pure preflight is repeated against actual bars.
        if let ResearchRequest::GraphBacktest {
            graph_signal,
            instruments,
            timeframe_ms,
            start_ms,
            end_ms,
            ..
        } = &request
        {
            let bars = end_ms
                .checked_sub(*start_ms)
                .and_then(|range| range.checked_div(*timeframe_ms))
                .ok_or("INVALID_GRAPH_RANGE")?;
            let (warmup, graph_sources) =
                okx_research::graph_signal::preflight_graph_sources(graph_signal, bars)?;
            let policy = replay::graph_oos_policy(
                usize::try_from(bars).map_err(|_| "graph_oos.range:RESOURCE_LIMIT")?,
                warmup,
            )?;
            // Train and holdout are scored with separate ledgers. Budget the
            // combined causal prefix work before job admission/source I/O.
            let replay_bars = bars
                .checked_add(policy.split_index as u64)
                .ok_or("graph_oos.range:RESOURCE_LIMIT")?;
            okx_research::graph_signal::preflight_graph(graph_signal, replay_bars)?;
            // Bind exactly the projected candle sources for each instrument
            // to the same typed contract as Market, before job/source I/O.
            let range = okx_analysis::time_series::ClosedRange::normalize(
                *start_ms,
                *end_ms,
                *timeframe_ms,
            )
            .map_err(|reason| format!("graph_signal.range:{reason}"))?;
            for (index, instrument) in instruments.iter().enumerate() {
                for source in &graph_sources {
                    source.bind(instrument, range, index)?;
                }
            }
        }
        if let ResearchRequest::GraphGrid {
            graph_signal,
            variants,
            instruments,
            timeframe_ms,
            start_ms,
            end_ms,
            fragment,
            costs,
            ..
        } = &request
        {
            if instruments.len() != 1 || *timeframe_ms == 0 {
                return Err("GRAPH_GRID_SINGLE_INSTRUMENT_REQUIRED".into());
            }
            if !matches!(costs.funding_mode, FundingMode::ZeroAssumption) {
                return Err("GRAPH_GRID_FUNDING_SOURCE_UNAVAILABLE".into());
            }
            let range =
                okx_analysis::time_series::ClosedRange::strict(*start_ms, *end_ms, *timeframe_ms)
                    .map_err(|reason| format!("graph_grid.range:{reason}"))?;
            if let Some(fragment) = fragment
                && fragment.content_sha256
                    != okx_research::canonical_sha256(&fragment.steps)
                        .map_err(|_| "GRAPH_FRAGMENT_HASH_INVALID")?
            {
                return Err("GRAPH_FRAGMENT_HASH_MISMATCH".into());
            }
            let admission = okx_research::graph_grid::preflight_graph_grid(
                graph_signal,
                variants,
                range.expected_bars,
            )?;
            for candidate in admission.candidates() {
                let (_, sources) = okx_research::graph_signal::preflight_graph_sources_closed(
                    candidate.graph(),
                    range.expected_bars,
                )?;
                for source in sources {
                    source.bind(&instruments[0], range, 0)?;
                }
            }
        }
        // Both graphs are compiled against their OWN native closed grids.
        // Their Boolean/Event outputs are the only values allowed to cross
        // the explicit source-aware close join. No price-unit arithmetic,
        // second replay engine or pre-close senior candle is introduced.
        if let ResearchRequest::JointGraphStudy {
            primary,
            secondary,
            primary_graph,
            secondary_graph,
            ..
        } = &request
        {
            let ports = [(primary, primary_graph), (secondary, secondary_graph)];
            let mut total_cells = 0u64;
            for (index, (port, graph)) in ports.into_iter().enumerate() {
                let range = okx_analysis::time_series::ClosedRange::strict(
                    port.start_ms,
                    port.end_ms,
                    port.timeframe_ms,
                )
                .map_err(|_| "JOINT_GRAPH_RANGE_INVALID")?;
                // One typed preflight compiles and proves the native stream,
                // including warmup and projected candle sources. The checked
                // cells estimate is the same bars × graph steps contract as
                // the protocol, without compiling this graph a second time.
                let (_, sources) = okx_research::graph_signal::preflight_graph_sources_closed(
                    graph,
                    range.expected_bars,
                )?;
                let cells = range
                    .expected_bars
                    .checked_mul(graph.graph.steps.len() as u64)
                    .ok_or("JOINT_GRAPH_CELLS_LIMIT")?;
                total_cells = total_cells
                    .checked_add(cells)
                    .ok_or("JOINT_GRAPH_CELLS_LIMIT")?;
                for source in sources {
                    source.bind(&port.instrument, range, index)?;
                }
            }
            if total_cells > 8_000_000 {
                return Err("JOINT_GRAPH_CELLS_LIMIT".into());
            }
        }
        // The two-spot model is an explicitly bounded full-semantic-export
        // slice. Compile both existing causal graphs before durable admission
        // and bind only the actual checked candle source ports. No second
        // graph evaluator, historical publication claim or venue fallback.
        let portfolio_admission = match &request {
            ResearchRequest::PortfolioBacktest {
                primary,
                secondary,
                primary_graph,
                secondary_graph,
                validation,
                ..
            } => Some((
                primary,
                secondary,
                primary_graph,
                secondary_graph,
                validation.as_ref(),
            )),
            ResearchRequest::JointGatePortfolioBacktest {
                primary,
                secondary,
                primary_graph,
                secondary_graph,
                ..
            } => Some((primary, secondary, primary_graph, secondary_graph, None)),
            _ => None,
        };
        if let Some((primary, secondary, primary_graph, secondary_graph, validation)) =
            portfolio_admission
        {
            let count = (primary.end_ms - primary.start_ms) / primary.timeframe_ms;
            if count > 8192 {
                return Err("PORTFOLIO_BARS_LIMIT:8192".into());
            }
            let range = okx_analysis::time_series::ClosedRange::strict(
                primary.start_ms,
                primary.end_ms,
                primary.timeframe_ms,
            )
            .map_err(|_| "PORTFOLIO_RANGE_INVALID")?;
            let mut warmup = 0;
            let mut cells = 0_u64;
            for (index, (port, graph)) in [(primary, primary_graph), (secondary, secondary_graph)]
                .into_iter()
                .enumerate()
            {
                let (needed, sources) = okx_research::graph_signal::preflight_graph_sources_closed(
                    graph,
                    range.expected_bars,
                )?;
                warmup = warmup.max(needed);
                cells = cells
                    .checked_add(
                        range
                            .expected_bars
                            .checked_mul(graph.graph.steps.len() as u64)
                            .ok_or("PORTFOLIO_GRAPH_CELLS_LIMIT")?,
                    )
                    .ok_or("PORTFOLIO_GRAPH_CELLS_LIMIT")?;
                for source in sources {
                    source.bind(&port.instrument, range, index)?;
                }
            }
            if cells > 8_000_000 {
                return Err("PORTFOLIO_GRAPH_CELLS_LIMIT".into());
            }
            let bars = usize::try_from(count).map_err(|_| "PORTFOLIO_BARS_LIMIT")?;
            if let Some(
                okx_research_protocol::analytics::PortfolioValidationSpec::ExpandingWalkForward {
                    train_fraction_bps,
                    folds,
                    ..
                },
            ) = validation
            {
                let windows = okx_strategy_core::portfolio_validation::expanding_portfolio_folds(
                    bars,
                    *train_fraction_bps,
                    *folds,
                )
                .map_err(str::to_owned)?;
                if windows
                    .first()
                    .is_none_or(|fold| fold.train_end_index.saturating_sub(warmup) < 60)
                {
                    return Err("PORTFOLIO_VALIDATION_INSUFFICIENT_TRAIN".into());
                }
            } else {
                replay::graph_oos_policy(bars, warmup)?;
            }
        }
        // Estimate the complete batch before SQL admission or fetching candles.
        // Large requests are rejected before any allocation or source I/O.
        let memory_mib = budget::estimated_mib(&request)?;
        // P1-A1: validate both immutable SPOT source ports and their exact
        // native units BEFORE durable SQL admission. No historical-publication
        // proof, price conversion, secondary trading leg or venue fallback.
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
        } = &request
        {
            let bounds = [primary, secondary]
                .into_iter()
                .enumerate()
                .map(|(index, port)| {
                    let range = okx_analysis::time_series::ClosedRange::strict(
                        port.start_ms,
                        port.end_ms,
                        port.timeframe_ms,
                    )
                    .map_err(str::to_owned)?;
                    okx_analysis::query_plan::SeriesSource::Close.bind(
                        &port.instrument,
                        range,
                        index,
                    )
                })
                .collect::<Result<Vec<_>, String>>()?;
            if bounds[0].instrument.quote_currency != bounds[1].instrument.quote_currency {
                return Err("JOINT_QUOTE_CURRENCY_MISMATCH".into());
            }
            let ports = (primary.clone(), secondary.clone());
            let store = self.artifacts.clone();
            let bounded_named = matches!(&named, Some(NamedHistoricalJob::Portfolio(_)));
            self.cpu
                .run(Default::default(), move |_| {
                    for port in [&ports.0, &ports.1] {
                        let expected = pinned_dataset::PinnedExpected {
                            instrument: &port.instrument,
                            timeframe_ms: port.timeframe_ms,
                            start_ms: port.start_ms,
                            end_ms: port.end_ms,
                        };
                        if bounded_named {
                            let metadata = pinned_dataset::verify_pinned_graph_dataset(
                                &store,
                                &port.artifact_id,
                                &expected,
                                8192,
                            )?;
                            if metadata.bar_count as u64
                                != (port.end_ms - port.start_ms) / port.timeframe_ms
                            {
                                return Err("PINNED_DATASET_MISMATCH".into());
                            }
                        } else {
                            pinned_dataset::verify_pinned_dataset(
                                &store,
                                &port.artifact_id,
                                &expected,
                            )?;
                        }
                    }
                    Ok(())
                })
                .await?;
        }
        // Immutable input is verified BEFORE durable SQL admission and any
        // public source request. Stream pages under the existing bounded CPU
        // executor instead of holding an entire dataset in a queued job.
        if let ResearchRequest::GraphBacktest {
            input: GraphBacktestInput::PinnedDataset { artifact_id },
            instruments,
            timeframe_ms,
            start_ms,
            end_ms,
            ..
        }
        | ResearchRequest::GraphGrid {
            input: GraphBacktestInput::PinnedDataset { artifact_id },
            instruments,
            timeframe_ms,
            start_ms,
            end_ms,
            ..
        } = &request
        {
            let (artifact_id, instrument) = (artifact_id.clone(), instruments[0].clone());
            let (timeframe_ms, start_ms, end_ms) = (*timeframe_ms, *start_ms, *end_ms);
            let store = self.artifacts.clone();
            let bounded_named = named.is_some();
            self.cpu
                .run(Default::default(), move |_| {
                    let expected = pinned_dataset::PinnedExpected {
                        instrument: &instrument,
                        timeframe_ms,
                        start_ms,
                        end_ms,
                    };
                    if bounded_named {
                        let metadata = pinned_dataset::verify_pinned_graph_dataset(
                            &store,
                            &artifact_id,
                            &expected,
                            10_000,
                        )?;
                        if metadata.bar_count as u64 != (end_ms - start_ms) / timeframe_ms {
                            return Err("PINNED_DATASET_MISMATCH".into());
                        }
                        Ok(())
                    } else {
                        pinned_dataset::verify_pinned_dataset(&store, &artifact_id, &expected)
                            .map(|_| ())
                    }
                })
                .await?;
        }
        if let ResearchRequest::GraphGridCostStress {
            source, scenarios, ..
        } = &request
        {
            let service = self.clone();
            let source = source.clone();
            let scenarios = scenarios.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    service.preflight_graph_grid_cost_stress(&source, &scenarios)
                })
                .await?;
        }
        if let ResearchRequest::GraphGridOosCostStress { source, .. } = &request {
            let service = self.clone();
            let source = source.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    service.preflight_graph_grid_oos_cost_stress(&source)
                })
                .await?;
        }
        if let ResearchRequest::GraphGridOosTemporalAttribution { source, .. } = &request {
            let service = self.clone();
            let source = source.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    service.preflight_graph_grid_oos_temporal_attribution(&source)
                })
                .await?;
        }
        if let ResearchRequest::GraphGridOosMultiPeriodRobustness { sources, .. } = &request {
            let service = self.clone();
            let sources = sources.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    service.preflight_graph_grid_oos_multi_period_robustness(&sources)
                })
                .await?;
        }
        if let ResearchRequest::GraphGridAnchorTransfer {
            anchor, targets, ..
        } = &request
        {
            let service = self.clone();
            let anchor = anchor.clone();
            let targets = targets.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    service.preflight_graph_grid_anchor_transfer(&anchor, &targets)
                })
                .await?;
        }
        if let ResearchRequest::PortfolioAnchorTransfer {
            anchor, targets, ..
        } = &request
        {
            let service = self.clone();
            let anchor = anchor.clone();
            let targets = targets.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    service.preflight_portfolio_anchor_transfer(&anchor, &targets)
                })
                .await?;
        }
        // Keep old immutable result IDs readable, but do not reuse the old
        // computation identity after a replay semantic change. The selected
        // namespace now also binds lossless f64 source/JSON deserialization;
        // older best-effort-float results remain available through Result.
        let (job_version, semantic_version) = research_job_versions(&request);
        let hash = match &named {
            Some(NamedHistoricalJob::Backtest(named)) => okx_research::canonical_sha256(&(
                "analytics/537.pinned-named-graph-v1",
                &request,
                &named.request,
            )),
            Some(NamedHistoricalJob::Grid(named)) => okx_research::canonical_sha256(&(
                "analytics/537.pinned-named-grid-v1",
                &request,
                &named.request,
            )),
            Some(NamedHistoricalJob::Portfolio(named)) => okx_research::canonical_sha256(&(
                "analytics/537.pinned-named-portfolio-v1",
                &request,
                &named.request,
            )),
            None => okx_research::canonical_sha256(&(job_version, &request)),
        }
        .map_err(|e| e.to_string())?;
        let hash = hash.strip_prefix("sha256:").unwrap_or(&hash).to_owned();
        let key = match &request {
            ResearchRequest::PinDataset {
                idempotency_key, ..
            }
            | ResearchRequest::Backtest {
                idempotency_key, ..
            }
            | ResearchRequest::GraphBacktest {
                idempotency_key, ..
            }
            | ResearchRequest::GraphGrid {
                idempotency_key, ..
            }
            | ResearchRequest::GraphGridCostStress {
                idempotency_key, ..
            }
            | ResearchRequest::GraphGridOosCostStress {
                idempotency_key, ..
            }
            | ResearchRequest::GraphGridOosTemporalAttribution {
                idempotency_key, ..
            }
            | ResearchRequest::GraphGridOosMultiPeriodRobustness {
                idempotency_key, ..
            }
            | ResearchRequest::GraphGridAnchorTransfer {
                idempotency_key, ..
            }
            | ResearchRequest::PortfolioAnchorTransfer {
                idempotency_key, ..
            }
            | ResearchRequest::Grid {
                idempotency_key, ..
            }
            | ResearchRequest::JointAnalysis {
                idempotency_key, ..
            }
            | ResearchRequest::JointGraphStudy {
                idempotency_key, ..
            }
            | ResearchRequest::PortfolioBacktest {
                idempotency_key, ..
            }
            | ResearchRequest::JointGatePortfolioBacktest {
                idempotency_key, ..
            }
            | ResearchRequest::PairResidualStudy {
                idempotency_key, ..
            }
            | ResearchRequest::Benchmark { idempotency_key } => idempotency_key.clone(),
            _ => return Err("INVALID_JOB_REQUEST".into()),
        };
        let mut semantic = serde_json::to_value(&request).map_err(|e| e.to_string())?;
        semantic
            .as_object_mut()
            .ok_or("INVALID_JOB_REQUEST")?
            .remove("idempotency_key");
        let semantic_hash = match &named {
            Some(NamedHistoricalJob::Backtest(named)) => okx_research::canonical_sha256(&(
                "analytics/semantic/537.pinned-named-graph-v1",
                semantic,
                &named.request,
            )),
            Some(NamedHistoricalJob::Grid(named)) => okx_research::canonical_sha256(&(
                "analytics/semantic/537.pinned-named-grid-v1",
                semantic,
                &named.request,
            )),
            Some(NamedHistoricalJob::Portfolio(named)) => okx_research::canonical_sha256(&(
                "analytics/semantic/537.pinned-named-portfolio-v1",
                semantic,
                &named.request,
            )),
            None => okx_research::canonical_sha256(&(semantic_version, semantic)),
        }
        .map_err(|e| e.to_string())?;
        let key =
            okx_research_protocol::research_ipc::IdempotencyKey::new(key).map_err(str::to_owned)?;
        let runner = RunnerGuard::new(self.runners.clone());
        use jobs::{NamedHistoricalKind as Kind, NamedHistoricalLineage as Lineage};
        let lineage = match &named {
            Some(NamedHistoricalJob::Backtest(input)) => {
                Some(Lineage::new(Kind::GraphBacktest, &input.request)?)
            }
            Some(NamedHistoricalJob::Grid(input)) => {
                Some(Lineage::new(Kind::GraphGrid, &input.request)?)
            }
            Some(NamedHistoricalJob::Portfolio(input)) => {
                Some(Lineage::new(Kind::PortfolioBacktest, &input.request)?)
            }
            None => None,
        };
        let (job, new, cancel) = if lineage.is_some() {
            self.jobs
                .enqueue_semantic_with_lineage_async(key, hash.clone(), semantic_hash, lineage)
                .await?
        } else {
            self.jobs
                .enqueue_semantic_async(key, hash.clone(), semantic_hash)
                .await?
        };
        let hash = job.id.clone();
        tracing::info!(job_id = %hash, stage = "admission", state = if new { "queued" } else { "replayed" }, "research job admission");
        if !new {
            return Ok(json!(job));
        }
        let this = self.clone();
        tokio::spawn(async move {
            let _runner = runner;
            let progress = match &request {
                ResearchRequest::Grid {
                    instruments,
                    variants,
                    ..
                } => Some(Arc::new(candidate_progress::Tracker::new(
                    instruments.len(),
                    variants.len(),
                ))),
                ResearchRequest::GraphGrid { variants, .. } => Some(Arc::new(
                    candidate_progress::Tracker::new(1, variants.len()),
                )),
                _ => None,
            };
            if let Some(progress) = &progress {
                let _ = candidate_progress::publish(
                    this.jobs.clone(),
                    hash.clone(),
                    progress.snapshot(),
                )
                .await;
            }
            // The outer slot outlives the inner computation future. This is
            // deliberate: the lease must survive its terminal SQLite write.
            let mut active_lease = None;
            let source_meter = Arc::new(crate::source_io::SourceIoMeter::default());
            let outcome = {
                let outcome = crate::source_io::observe(source_meter.clone(), async {
                    // Bounded SQL admission happens at submit. Accepted queued
                    // jobs wait for an existing heavy permit instead of becoming
                    // FAILED because two other research jobs are in progress.
                    // One typed lease owns BOTH existing resource permits. If a
                    // queued request is cancelled, all partial reservations drop.
                    // Keep the lease through artifact publication and SQL commit.
                    let lease = resource_gate::acquire(
                        &this.heavy, &this.research_memory, memory_mib, &cancel,
                    ).await?;
                    tracing::info!(job_id = %hash, reserved_mib = lease.reserved_mib,
                        wait_ms = lease.wait_ms, phase = "research_resource_acquired",
                        "research resource lease acquired");
                    let queue_wait_ms = lease.wait_ms;
                    active_lease = Some(lease);
                    this.jobs
                        .update_with_observation_async(
                            hash.clone(), jobs::State::Running, None, None,
                            Some(queue_wait_ms), None,
                        )
                        .await?;
                    tracing::info!(job_id = %hash, stage = "execution", state = "running", "research job running");
                    if matches!(request, ResearchRequest::Benchmark { .. }) {
                        return benchmark::run(
                            this.cpu.clone(),
                            this.artifacts.clone(),
                            cancel.clone(),
                            this.producer.clone(),
                        )
                        .await;
                    }
                    if matches!(&request, ResearchRequest::PinDataset { .. }) {
                        return this.execute_pin_dataset(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::JointAnalysis { .. }) {
                        return this.execute_joint_analysis(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::JointGraphStudy { .. }) {
                        return this.execute_joint_graph_study(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::PortfolioBacktest { validation: Some(_), .. }) {
                        return this.execute_portfolio_validation(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::PortfolioBacktest { .. }) {
                        let named = match named {
                            Some(NamedHistoricalJob::Portfolio(input)) => Some(*input),
                            None => None,
                            _ => return Err("NAMED_JOB_KIND_MISMATCH".into()),
                        };
                        return this.execute_portfolio_backtest(request, cancel.clone(), named).await;
                    }
                    if matches!(&request, ResearchRequest::JointGatePortfolioBacktest { .. }) {
                        return this.execute_joint_gate_portfolio_backtest(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::PortfolioAnchorTransfer { .. }) {
                        return this.execute_portfolio_anchor_transfer(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::PairResidualStudy { .. }) {
                        return this.execute_pair_residual_study(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::GraphGrid { .. }) {
                        let named = match named {
                            Some(NamedHistoricalJob::Grid(input)) => Some(input),
                            None => None,
                            _ => return Err("NAMED_JOB_KIND_MISMATCH".into()),
                        };
                        return this.execute_graph_grid(request, cancel.clone(), named, progress.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::GraphGridCostStress { .. }) {
                        return this.execute_graph_grid_cost_stress(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::GraphGridOosCostStress { .. }) {
                        return this.execute_graph_grid_oos_cost_stress(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::GraphGridOosTemporalAttribution { .. }) {
                        return this.execute_graph_grid_oos_temporal_attribution(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::GraphGridOosMultiPeriodRobustness { .. }) {
                        return this.execute_graph_grid_oos_multi_period_robustness(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::GraphGridAnchorTransfer { .. }) {
                        return this.execute_graph_grid_anchor_transfer(request, cancel.clone()).await;
                    }
                    let instruments = match &request {
                        ResearchRequest::Backtest { instruments, .. }
                        | ResearchRequest::GraphBacktest { instruments, .. }
                        | ResearchRequest::Grid { instruments, .. } => instruments.clone(),
                        _ => unreachable!(),
                    };
                    if instruments.len() == 1 {
                        let named = match named {
                            Some(NamedHistoricalJob::Backtest(input)) => Some(input),
                            None => None,
                            _ => return Err("NAMED_JOB_KIND_MISMATCH".into()),
                        };
                        return this
                            .execute_one_observed(
                                request,
                                cancel.clone(),
                                progress.clone().map(|p| (p, 0)),
                                named,
                            )
                            .await;
                    }
                    let mut work = stream::iter(instruments.into_iter().enumerate().map(
                        |(index, instrument)| {
                            let service = this.clone();
                            let mut single = request.clone();
                            let token = cancel.clone();
                            let observation = progress.clone().map(|p| (p, index));
                            match &mut single {
                                ResearchRequest::Backtest { instruments, .. }
                                | ResearchRequest::GraphBacktest { instruments, .. }
                                | ResearchRequest::Grid { instruments, .. } => {
                                    *instruments = vec![instrument.clone()]
                                }
                                _ => unreachable!(),
                            };
                            async move {
                                (
                                    index,
                                    instrument,
                                    service
                                        .execute_one_observed(single, token, observation, None)
                                        .await,
                                )
                            }
                        },
                    ))
                    .buffer_unordered(4);
                    let mut rows = Vec::new();
                    let mut artifacts = Vec::new();
                    while let Some((index, instrument, outcome)) = work.next().await {
                        if cancel.load(Ordering::Acquire) {
                            return Err("CANCELLED".into());
                        }
                        let store = this.artifacts.clone();
                        let producer = this.producer.clone();
                        let previous_rows = rows;
                        let previous_artifacts = artifacts;
                        let (next_rows,next_artifacts,manifest)=this.cpu.run(cancel.clone(),move |_|{
                            let mut rows=previous_rows;let mut artifacts=previous_artifacts;
                        let row=match outcome {Ok(artifact)=>{
                            let result:Value=store.read_evidence_json(&artifact).map_err(|e|e.to_string())?;
                            let experiment_id=result["experiment_artifact"].as_str().ok_or("REPLAY_EXPERIMENT_MISSING")?;
                            let experiment:Value=store.read_evidence_json(experiment_id).map_err(|e|e.to_string())?;
                            if experiment["instrument"]!=instrument || experiment["economic_basis"]["instrument"]!=instrument {
                                return Err("REPLAY_ECONOMIC_INSTRUMENT_MISMATCH".into());
                            }
                            let quote=experiment["economic_basis"]["quote_currency"].as_str().ok_or("REPLAY_CURRENCY_MISSING")?;
                            let product=experiment["economic_basis"]["product"].as_str().ok_or("REPLAY_PRODUCT_MISSING")?;
                            // Verify exact money before acknowledging this successful
                            // instrument; malformed evidence must not enter a total.
                            okx_research::economics::QuoteAmount::parse_exact(quote,result["summary"]["pnl_exact"].as_str().ok_or("REPLAY_EXACT_PNL_MISSING")?)?;
                            let audit = result.get("economic_audit")
                                .filter(|value| value.is_object())
                                .ok_or("REPLAY_ECONOMIC_AUDIT_MISSING")?;
                            if audit["schema"] != okx_research::economic_audit::REPLAY_ECONOMIC_AUDIT_VERSION
                                || audit["settlement_currency"] != quote
                                || audit["result_hash"] != result["hash"]
                                || audit["dataset_hash"] != result["dataset_hash"]
                                || audit["net_exact"] != result["summary"]["pnl_exact"]
                            {
                                return Err("REPLAY_ECONOMIC_AUDIT_MISMATCH".into());
                            }
                            artifacts.push(artifact.clone());
                            json!({"index":index,"instrument":instrument,"state":"completed","artifact":artifact,
                                "quote_currency":quote,"product":product,"summary":result["summary"],
                                "economic_audit":audit,
                                "dataset_hash":result["dataset_hash"],"grid":result["grid"],
                                "trades_cursor":format!("instrument:{index}:0")})
                        },Err(error)=>json!({"index":index,"instrument":instrument,"state":"failed",
                            "reason_code":jobs::job_diagnostics::safe_reason(&error)})};
                        rows.push(row);rows.sort_by_key(|r|r["index"].as_u64().unwrap_or(0));
                        let economics=independent_replay_currency_totals(&rows)?;
                        let page=store.publish_evidence(&rows).map_err(|e|e.to_string())?.0;
                        let manifest=store.publish_evidence(&json!({"kind":"research_batch","schema":"okx.research.batch/518.1","producer":producer,
                            "summary":{"semantics":"independent_instruments","quality":if artifacts.len()==rows.len(){"complete"}else{"partial"},
                            "completed":artifacts.len(),"failed":rows.len()-artifacts.len(),"economic_totals":economics},
                            "row_pages":[page],"total_rows":rows.len(),"instrument_artifacts":artifacts,"instruments":rows})).map_err(|e|e.to_string())?.0;

                            Ok((rows,artifacts,manifest))
                        }).await?;
                        rows = next_rows;
                        artifacts = next_artifacts;
                        this.jobs
                            .update_async(hash.clone(), jobs::State::Running, Some(manifest), None)
                            .await?;
                    }
                    // Exhausted source failures have a diagnostic artifact,
                    // not a successful research result. Preserve its last
                    // immutable root in the FAILED job for bounded summary
                    // and export, while never reporting completed/100%.
                    if artifacts.is_empty() {
                        let retryable = rows.iter().all(|row| {
                            row["reason_code"] == "MARKET_SOURCE_RETRYABLE"
                        });
                        return Err(if retryable {
                            "RESEARCH_BATCH_SOURCE_RETRYABLE"
                        } else {
                            "RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED"
                        }
                        .into());
                    }
                    this.jobs
                        .get_async(hash.clone())
                        .await?
                        .artifact
                        .ok_or_else(|| "EMPTY_BATCH".into())
                });
                // Poll observations alongside the existing job future. One bounded
                // snapshot per tick; no detached consumer survives any exit path.
                tokio::pin!(outcome);
                let mut tick = tokio::time::interval(std::time::Duration::from_millis(100));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut committed = None;
                loop {
                    tokio::select! {
                        result = &mut outcome => break result,
                        _ = tick.tick(), if progress.is_some() => {
                            let value = progress.as_ref().unwrap().snapshot();
                            if committed.as_ref() != Some(&value) && candidate_progress::publish(this.jobs.clone(), hash.clone(), value.clone()).await.is_ok() {
                                committed = Some(value);
                            }
                        }
                    }
                }
            };
            if let Some(progress) = &progress {
                let _ = candidate_progress::publish(
                    this.jobs.clone(),
                    hash.clone(),
                    progress.snapshot(),
                )
                .await;
            }
            // Source attempts piggyback on the existing terminal SQL write.
            // If the meter failed or cancellation won, absence stays unknown.
            let source_observation = source_meter.job_observation();
            match outcome {
                Ok(a) => {
                    match this.jobs.update_with_observation_async(
                        hash.clone(), jobs::State::Completed, Some(a), None,
                        None, source_observation,
                    ).await {
                        Ok(true) => tracing::info!(job_id = %hash, stage = "terminal", state = "completed", "research job completed"),
                        Ok(false) => tracing::info!(job_id = %hash, stage = "terminal", state = "cancelled", "late research completion rejected by cancellation fence"),
                        Err(_) => tracing::warn!(job_id = %hash, stage = "terminal", reason_code = "RESEARCH_TERMINAL_COMMIT_FAILED", "research result not committed"),
                    }
                }
                Err(e) => {
                    let state = if cancel.load(Ordering::Acquire) {
                        jobs::State::Cancelled
                    } else {
                        jobs::State::Failed
                    };
                    let reason_code = jobs::job_diagnostics::safe_reason(&e);
                    let terminal_state = if state == jobs::State::Cancelled { "cancelled" } else { "failed" };
                    let artifact = this
                        .jobs
                        .get_async(hash.clone())
                        .await
                        .ok()
                        .and_then(|j| j.artifact);
                    match this.jobs.update_with_observation_async(
                        hash.clone(), state, artifact, Some(e),
                        None, source_observation,
                    ).await {
                        Ok(true) => tracing::info!(job_id = %hash, stage = "terminal", state = terminal_state, reason_code, "research job ended"),
                        Ok(false) => tracing::info!(job_id = %hash, stage = "terminal", state = "cancelled", "late research failure rejected by cancellation fence"),
                        Err(_) => tracing::warn!(job_id = %hash, stage = "terminal", reason_code = "RESEARCH_TERMINAL_COMMIT_FAILED", "research terminal state not committed"),
                    }
                }
            }
            // Cancel, error and success all release permits only after the
            // durable terminal transition has been attempted.
            drop(active_lease);
        }.instrument(tracing::Span::current()));
        Ok(json!(job))
    }
    #[cfg(test)]
    pub(super) async fn execute_one(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        self.execute_one_observed(request, cancel, None, None).await
    }
    async fn execute_one_observed(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
        observation: Option<(Arc<candidate_progress::Tracker>, usize)>,
        named: Option<named_graph::NamedJobInput>,
    ) -> Result<String, String> {
        let (
            instruments,
            ms,
            start,
            end,
            strategy,
            variants,
            graph_signal,
            costs,
            mode,
            seed,
            is_grid,
            graph_input,
        ) = match request {
            ResearchRequest::Backtest {
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                strategy_id,
                parameters,
                costs,
                data_mode,
                seed,
                ..
            } => (
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                Some(strategy_id),
                vec![parameters],
                None,
                costs,
                data_mode,
                seed,
                false,
                None,
            ),
            ResearchRequest::Grid {
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                strategy_id,
                variants,
                costs,
                data_mode,
                seed,
                ..
            } => (
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                Some(strategy_id),
                variants,
                None,
                costs,
                data_mode,
                seed,
                true,
                None,
            ),
            ResearchRequest::GraphBacktest {
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                input,
                graph_signal,
                costs,
                data_mode,
                seed,
                ..
            } => (
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                None,
                Vec::new(),
                Some(graph_signal),
                costs,
                data_mode,
                seed,
                false,
                Some(input),
            ),
            _ => unreachable!(),
        };
        if instruments.len() != 1 {
            return Err("REPLAY_REQUIRES_EXACTLY_ONE_INSTRUMENT".into());
        }
        if strategy.as_deref().is_some_and(|name| {
            !matches!(
                name,
                "ema_cross_v1"
                    | "ema_momentum_confirm_v1"
                    | okx_analysis::operators::BREAKOUT_STRATEGY_ID
                    | "no_trade"
                    | "close_momentum"
                    | "two_bar_momentum"
            )
        }) {
            return Err("UNSUPPORTED_STRATEGY".into());
        }
        if matches!(mode, ResearchDataMode::HistoricalObserved) {
            return Err("HISTORICAL_RULES_AND_FEES_UNAVAILABLE".into());
        }
        // Pinned input reuses immutable SHA-verified OHLCV pages after the
        // job's resource lease. Its pre-admission check ran in `submit`;
        // repeat verification here so eviction/restart cannot change data.
        // PublicSourceRequest must never be constructed on this branch.
        let pinned = match graph_input {
            Some(GraphBacktestInput::PinnedDataset { artifact_id }) => {
                let store = self.artifacts.clone();
                let instrument = instruments[0].clone();
                let bounded_named = named.is_some();
                Some(
                    self.cpu
                        .run(cancel.clone(), move |_| {
                            let expected = pinned_dataset::PinnedExpected {
                                instrument: &instrument,
                                timeframe_ms: ms,
                                start_ms: start,
                                end_ms: end,
                            };
                            if bounded_named {
                                let dataset = pinned_dataset::load_pinned_graph_dataset(
                                    &store,
                                    &artifact_id,
                                    &expected,
                                    10_000,
                                )?;
                                if dataset.metadata.bar_count as u64 != (end - start) / ms {
                                    return Err("PINNED_DATASET_MISMATCH".into());
                                }
                                Ok(dataset)
                            } else {
                                pinned_dataset::load_pinned_dataset(&store, &artifact_id, &expected)
                            }
                        })
                        .await?,
                )
            }
            _ => None,
        };
        // K9: ordinary research jobs use the existing central public-IP
        // queued admission. Pinned jobs do not touch the network boundary.
        let mut bars = if let Some(dataset) = &pinned {
            dataset.bars.clone()
        } else {
            tokio::select! {loaded=self.sources.candles(&instruments[0],ms,start,end,true)=>loaded?,_=cpu_executor::cancelled(cancel.clone())=>return Err("CANCELLED".into())}
        };
        let expected_start = start.div_ceil(ms).saturating_mul(ms);
        let expected_end = end / ms * ms;
        if bars.first().is_none_or(|b| b.time > expected_start)
            || bars
                .last()
                .is_none_or(|b| b.time.saturating_add(ms) < expected_end)
        {
            return Err("CANDLE_RANGE_INCOMPLETE".into());
        }
        if bars
            .windows(2)
            .any(|pair| pair[1].time != pair[0].time.saturating_add(ms))
        {
            return Err("CANDLE_INTERIOR_GAP".into());
        }
        if bars.len().saturating_mul(512) > 256 * 1024 * 1024 {
            return Err("RESEARCH_MEMORY_LIMIT".into());
        }
        let graph_warmup = graph_signal
            .as_ref()
            .map(|signal| okx_research::graph_signal::preflight_graph(signal, bars.len() as u64))
            .transpose()?;
        if let Some(warmup) = graph_warmup {
            replay::graph_oos_policy(bars.len(), warmup)?;
        }
        let variants = if let Some(strategy_id) = strategy.as_deref() {
            variants
                .into_iter()
                .map(|p| p.warmup_for(strategy_id).map(|_| p))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        let first = variants.first().copied();
        let (mechanics, economic_basis, reference_capture) = if let Some(dataset) = &pinned {
            (
                dataset.metadata.mechanics.clone(),
                dataset.metadata.economic_basis.clone(),
                None,
            )
        } else if instruments[0].ends_with("-SWAP") {
            let reference = self
                .sources
                .bootstrap
                .research_current_reference(&instruments[0])
                .await
                .map_err(|e| e.to_string())?;
            if reference.instrument.contract_type.as_deref() != Some("linear") {
                return Err("UNSUPPORTED_INVERSE_CONTRACT".into());
            }
            let contract = okx_research::economics::LinearContract::from_reference(
                &instruments[0],
                reference.instrument.contract_type.as_deref(),
                reference.instrument.contract_value.as_deref(),
                reference.instrument.contract_value_currency.as_deref(),
                reference.instrument.settle_currency.as_deref(),
            )?;
            let multiplier = contract.multiplier_f64()?;
            let source_hash = okx_research::canonical_sha256(&(
                "okx.public.reference.raw/v1",
                &reference.raw_body,
            ))
            .map_err(|error| error.to_string())?;
            // Keep the captured bytes; a detached digest alone cannot be
            // independently checked after the original venue response expires.
            let source_evidence = json!({
                "schema": "okx.research.reference-capture/v1",
                "instrument": instruments[0],
                "raw_body": &reference.raw_body,
                "reference_generation": &reference.reference_generation,
                "acquired_at_ms": &reference.acquired_at_ms,
                "contract_type": &reference.instrument.contract_type,
                "contract_value": &reference.instrument.contract_value,
                "contract_value_currency": &reference.instrument.contract_value_currency,
                "settle_currency": &reference.instrument.settle_currency,
            });
            (
                Mechanics::Linear {
                    contract_multiplier: multiplier,
                },
                json!({
                    "product": "linear_swap",
                    "instrument": contract.instrument,
                    "base_asset": contract.base_asset,
                    "quote_currency": contract.quote_currency,
                    "contract_value": contract.base_per_contract.to_string(),
                    "contract_value_unit": "base_asset_per_contract",
                    "source_ct_val": reference.instrument.contract_value,
                    "source_ct_val_ccy": reference.instrument.contract_value_currency,
                    "source_ct_type": reference.instrument.contract_type,
                    "source_settle_currency": reference.instrument.settle_currency,
                    "reference_generation": reference.reference_generation,
                    "reference_acquired_at_ms": reference.acquired_at_ms,
                    "reference_capture_hash": source_hash,
                    "reference_time_basis": "current_at_replay_not_historical",
                    "replay_arithmetic": "f64_approximation",
                    "historical_rules_verified": false,
                    "historical_fees_verified": false,
                }),
                Some(source_evidence),
            )
        } else if instruments[0].split('-').count() == 2 {
            let pair = okx_research::economics::SpotPair::from_instrument(&instruments[0])?;
            (
                Mechanics::Spot,
                json!({
                    "product": "spot",
                    "instrument": pair.instrument,
                    "base_asset": pair.base_asset,
                    "quote_currency": pair.quote_currency,
                    "quantity_unit": "base_asset",
                    "price_unit": "quote_currency_per_base_asset",
                    "reference_time_basis": "pair_name_only_no_reference_capture",
                    "replay_arithmetic": "f64_approximation",
                    "historical_rules_verified": false,
                    "historical_fees_verified": false,
                }),
                None,
            )
        } else {
            return Err("UNSUPPORTED_INSTRUMENT_TYPE".into());
        };
        let mut economic_basis = economic_basis;
        let mut funding_capture = None;
        if matches!(costs.funding_mode, FundingMode::Observed) {
            let mut owned = (*bars).clone();
            if matches!(mechanics, Mechanics::Spot) {
                for b in &mut owned {
                    b.funding_rate = Some(0.0);
                }
                economic_basis["funding_policy"] = json!("not_applicable_spot");
            } else {
                // Include the final *actual closed bar's* settlement, even
                // when the requested right boundary is not grid-aligned.
                // Source reads use a half-open event range.
                let last_close = owned
                    .last()
                    .and_then(|bar| bar.time.checked_add(ms))
                    .ok_or("FUNDING_INVALID_BAR_GRID")?;
                let funding_end = last_close.checked_add(1).ok_or("FUNDING_INVALID_RANGE")?;
                let funding = self
                    .sources
                    .funding(&instruments[0], start, funding_end)
                    .await?;
                let bar_opens = owned.iter().map(|bar| bar.time).collect::<Vec<_>>();
                let allocation = okx_research::economics::allocate_funding_at_bar_close(
                    &bar_opens, ms, &funding,
                )?;
                for (bar, rate) in owned.iter_mut().zip(&allocation.bar_rates) {
                    bar.funding_rate = Some(*rate);
                }
                let capture_hash = okx_research::canonical_sha256(&(
                    "okx.research.realized-funding-events/v1",
                    &instruments[0],
                    start,
                    funding_end,
                    &funding,
                ))
                .map_err(|e| e.to_string())?;
                economic_basis["funding_event_alignment"] = json!({
                    "source":"okx/funding-rate-history",
                    "rate_basis":"realized_settlement_rate",
                    "join_semantics":"funding_event_at_preceding_closed_bar_end_no_forward_fill",
                    "allocation_schema":"okx.research.funding-bar-observation/v1",
                    "absence_semantics":"no_observed_settlement_event_not_observed_zero_rate",
                    "arithmetic_projection":"unobserved_settlement_contributes_zero_cashflow_not_zero_rate_evidence",
                    "valuation_price":"candle_close_proxy_not_venue_mark_price",
                    "observed_events":allocation.observed_events,
                    "attributed_events":allocation.attributed_events,
                    "pre_window_events_ignored":allocation.pre_window_events,
                    "observed_zero_rate_events":allocation.observed_zero_rate_events,
                    "bars_without_settlement":allocation.bars_without_settlement,
                    "first_event_ms":allocation.first_event_ms,
                    "last_event_ms":allocation.last_event_ms,
                    "max_observed_event_gap_ms":allocation.max_observed_gap_ms,
                    "max_allowed_gap_ms":okx_research::economics::MAX_FUNDING_EVENT_GAP_MS,
                    "expected_events":null,
                    "historical_cadence_verified":false,
                    "publication_time_verified":false,
                    "mark_price_verified":false,
                    "normalized_source_capture_hash":capture_hash
                });
                funding_capture = Some(json!({
                    "schema":"okx.research.funding-event-capture/v1",
                    "instrument":instruments[0],
                    "source":"okx/funding-rate-history",
                    "start_ms":start,"end_exclusive_ms":funding_end,
                    "rate_basis":"realized_settlement_rate",
                    "events":funding,
                    "normalized_capture_hash":capture_hash
                }));
            }
            bars = Arc::new(owned);
        }
        let execution = replay::ReplayExecution {
            mechanics,
            costs: Costs {
                maker_fee_bps: costs.maker_fee_bps,
                taker_fee_bps: costs.taker_fee_bps,
                slippage_bps: costs.slippage_bps,
                observed_funding: matches!(costs.funding_mode, FundingMode::Observed),
            },
            timeframe_ms: ms,
            historical_observed: matches!(mode, ResearchDataMode::HistoricalObserved),
            historical_rules: false,
            historical_fees: false,
            seed,
            stop_fraction: None,
            take_profit_fraction: None,
        };
        let spec = strategy.map(|strategy_id| ReplaySpec {
            strategy_id,
            parameters: first.expect("validated named replay has parameters"),
            mechanics: execution.mechanics.clone(),
            costs: execution.costs.clone(),
            timeframe_ms: execution.timeframe_ms,
            historical_observed: execution.historical_observed,
            historical_rules: execution.historical_rules,
            historical_fees: execution.historical_fees,
            seed: execution.seed,
            stop_fraction: execution.stop_fraction,
            take_profit_fraction: execution.take_profit_fraction,
        });
        let graph_spec = graph_signal.map(|graph| replay::GraphReplaySpec {
            graph,
            execution: execution.clone(),
        });
        if pinned
            .as_ref()
            .is_some_and(|dataset| dataset.metadata.bar_count != bars.len())
        {
            return Err("PINNED_DATASET_INVALID".into());
        }
        let pinned_dataset_hash = pinned
            .as_ref()
            .map(|dataset| dataset.metadata.dataset_hash.clone());
        let pinned_dataset_id = pinned
            .as_ref()
            .map(|dataset| dataset.metadata.dataset_id.clone());
        let store = self.artifacts.clone();
        let producer = self.producer.clone();
        let artifact=self.cpu.run(cancel.clone(),move|c|{
                    let cancelled=||c.load(Ordering::Acquire);
                    let dataset=if let Some(id)=&pinned_dataset_id {
                        // Reuse the original immutable input identity; never
                        // copy candle pages into an unrelated new dataset.
                        id.clone()
                    } else {
                        let mut chunks=Vec::new();
                        let mut digest=okx_research::strategy_registry::ChunkedDataHash::new(bars.len());
                        for chunk in bars.chunks(4096) {
                            if cancelled(){return Err("CANCELLED".into())}
                            digest.update(chunk)?;
                            chunks.push(store.publish_evidence(&chunk).map_err(|e|e.to_string())?.0);
                        }
                        let dataset_hash=digest.finish()?;
                        let volume_unit=if economic_basis["product"]=="spot" {"base_asset"} else {"contracts"};
                        let source_kind=if execution.costs.observed_funding {
                            "closed_candles_with_observed_funding_projection"
                        } else {
                            pinned_dataset::SOURCE_KIND
                        };
                        store.publish_evidence(&json!({
                            "schema":"okx.research.dataset/398.2",
                            "instrument":instruments[0],"timeframe_ms":ms,
                            "start_ms":start,"end_ms":end,"chunks":chunks,
                            "bar_count":bars.len(),"dataset_hash":dataset_hash,
                            "bar_time_basis":"utc_open_ms","volume_unit":volume_unit,
                            "source":{"venue":"okx","kind":source_kind,
                                "version":pinned_dataset::SOURCE_VERSION,
                                "availability":pinned_dataset::SOURCE_AVAILABILITY},
                            "economic_basis":economic_basis,
                        })).map_err(|e|e.to_string())?.0
                    };
                    // Persist the exact inputs and selection policy before any
                    // replay. This is immutable artifact metadata, not another
                    // job catalog, and its ID comes from the existing store.
                    let policy = if is_grid {
                        let named = spec.as_ref().ok_or("REPLAY_NAMED_SPEC_MISSING")?;
                        Some(replay::grid_policy(
                            bars.len(),
                            &named.strategy_id,
                            &variants,
                        )?)
                    } else {
                        None
                    };
                    let graph_oos_policy = graph_warmup
                        .map(|warmup| replay::graph_oos_policy(bars.len(), warmup))
                        .transpose()?;
                    let mut economic_basis = economic_basis;
                    if let Some(reference_capture) = reference_capture {
                        let id = store.publish_evidence(&reference_capture).map_err(|e|e.to_string())?.0;
                        economic_basis["reference_capture_artifact"] = json!(id);
                    }
                    if let Some(funding_capture) = funding_capture {
                        let id = store.publish_evidence(&funding_capture).map_err(|e|e.to_string())?.0;
                        economic_basis["funding_capture_artifact"] = json!(id);
                    }
                    let settlement_currency = economic_basis["quote_currency"]
                        .as_str()
                        .ok_or("REPLAY_CURRENCY_MISSING")?
                        .to_owned();
                    let mut experiment_inputs = json!({
                        "schema":"okx.research.experiment-inputs/v1",
                        "dataset_artifact":dataset,"instrument":instruments[0],
                        "requested_range":{"start_ms":start,"end_ms":end},
                        "effective_range":{"start_ms":bars.first().map(|b|b.time),"end_ms":bars.last().map(|b|b.time+ms)},
                        "bar_count":bars.len(),"timeframe_ms":ms,
                        "code_version":replay::CAUSAL_REPLAY_VERSION,"producer":producer,"spec":&spec,
                        "variants":variants,"selection_policy":policy,"economic_basis":economic_basis,
                        "result_role":"counterfactual_research_only"
                    });
                    if pinned_dataset_id.is_some() {
                        experiment_inputs["graph_input"] = json!({
                            "kind":"pinned_dataset","artifact_id":dataset
                        });
                    }
                    if let Some(graph) = &graph_spec {
                        experiment_inputs
                            .as_object_mut()
                            .ok_or("REPLAY_INPUTS_INVALID")?
                            .remove("spec");
                        experiment_inputs["graph_spec"] = json!(graph);
                        experiment_inputs["graph_warmup_bars"] =
                            json!(graph_warmup.ok_or("GRAPH_WARMUP_MISSING")?);
                        experiment_inputs["graph_oos_policy"] = json!(graph_oos_policy);
                    }
                    // Legacy publication is byte-for-byte unchanged. The named
                    // experiment also binds the final authored replay receipt.
                    let experiment = if named.is_none() {
                        Some(store.publish_evidence(&experiment_inputs).map_err(|e|e.to_string())?.0)
                    } else {
                        None
                    };
                    let (result, grid, graph_oos, score_start) = if let Some(graph) = &graph_spec {
                        let warmup = graph_warmup.ok_or("GRAPH_WARMUP_MISSING")?;
                        let oos = replay::graph_oos(&bars, graph, &cancelled)?;
                        if let Some(named) = &named {
                            experiment_inputs["named_graph_evidence"] = json!(named.evidence(&oos)?);
                        }
                        let split = oos.policy.split_index;
                        let train_audit = okx_research::economic_audit::audit_graph_replay(
                            &bars[..split], &execution, &oos.train,
                            &settlement_currency, warmup, split, &cancelled,
                        )?;
                        let graph_oos = GraphOosEvidence {
                            schema: "okx.research.graph-oos/v1".into(),
                            policy: oos.policy,
                            train: OosTrainEvidence {
                                summary: oos.train.summary.clone(),
                                result_hash: oos.train.hash.clone(),
                                dataset_hash: oos.train.dataset_hash.clone(),
                                economic_audit: train_audit,
                            },
                            holdout: OosHoldoutEvidence {
                                summary: oos.test.summary.clone(),
                                result_hash: oos.test.hash.clone(),
                                dataset_hash: oos.test.dataset_hash.clone(),
                            },
                            train_range: EvidenceRange {
                                start_ms: bars[warmup].time,
                                end_ms: bars[split].time,
                            },
                            holdout_range: EvidenceRange {
                                start_ms: bars[split].time,
                                end_ms: end,
                            },
                            selection: "predeclared_graph_no_optimization".into(),
                            historical_observed: false,
                        };
                        (
                            oos.test,
                            None,
                            Some(graph_oos),
                            split,
                        )
                    } else {
                        let named = spec.as_ref().ok_or("REPLAY_NAMED_SPEC_MISSING")?;
                        if is_grid {
                            let g = replay::grid_with_observer(
                                &bars,
                                named,
                                &variants,
                                &cancelled,
                                &|value| {
                                    if let Some((tracker, index)) = &observation {
                                        tracker.observe(*index, value)
                                    }
                                },
                            )?;
                            let split = g.split_index;
                            (
                                g.test,
                                Some(NamedGridEvidence {
                                    selected: g.selected,
                                    split_index: g.split_index,
                                    train_dataset_hash: g.train_dataset_hash,
                                    train_range: EvidenceRange {
                                        start_ms: bars[g.train_score_start_index].time,
                                        end_ms: bars[g.split_index].time,
                                    },
                                    warmup_bars: g.train_score_start_index,
                                    seed: named.seed,
                                    strategy_id: named.strategy_id.clone(),
                                    test_range: EvidenceRange {
                                        start_ms: bars[g.split_index].time,
                                        end_ms: end,
                                    },
                                    train: g.train,
                                    variants: g.variants,
                                    selection_warning: g.selection_warning,
                                }),
                                None,
                                split,
                            )
                        } else {
                            let warmup = first
                                .ok_or("EMPTY_VARIANTS")?
                                .warmup_for(&named.strategy_id)?;
                            (
                                replay::replay(&bars, named, warmup, bars.len(), &cancelled)?,
                                None,
                                None,
                                warmup,
                            )
                        }
                    };
                    if pinned_dataset_hash.as_deref().is_some_and(|expected| expected != result.dataset_hash) {
                        return Err("PINNED_DATASET_INVALID".into());
                    }
                    let audit = okx_research::economic_audit::audit_graph_replay(
                        &bars, &execution, &result, &settlement_currency,
                        score_start, bars.len(), &cancelled,
                    )?;
                    let experiment = match experiment {
                        Some(id) => id,
                        None => store.publish_evidence(&experiment_inputs).map_err(|e|e.to_string())?.0,
                    };
                    publish_replay(&store,&result,&dataset,ReplayPublication {
                        grid, graph_oos, experiment:Some(&experiment), graph_signal:graph_spec.as_ref().map(|spec| &spec.graph), economic_audit:Some(audit),
                        producer:producer.as_ref(),
                    },&cancelled)
                }).await?;
        Ok::<_, String>(artifact)
    }
}

#[cfg(test)]
mod t09_currency_batch_tests {
    use super::*;

    #[test]
    fn t10_benchmark_memory_evidence_uses_distinct_immutable_job_identity() {
        let benchmark: ResearchRequest = serde_json::from_value(json!({
            "action":"benchmark","idempotency_key":"t10-k9-memory-proof"
        }))
        .unwrap();
        assert_eq!(
            research_job_versions(&benchmark),
            (
                "analytics/518.5.resource-lease-rss-v1",
                "analytics/semantic/518.5.resource-lease-rss-v1",
            )
        );
        let replay: ResearchRequest = serde_json::from_value(json!({
            "action":"backtest","idempotency_key":"t10-replay-no-rehash",
            "instruments":["BTC-USDT-SWAP"],"timeframe_ms":60000,
            "start_ms":0,"end_ms":6000000,"strategy_id":"ema_cross_v1",
            "parameters":{"fast":2,"slow":4},
            "costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,
                "funding_mode":"zero_assumption"},"data_mode":"counterfactual"
        }))
        .unwrap();
        assert_eq!(
            research_job_versions(&replay).0,
            "analytics/518.6.lossless-float-replay-inputs-v1"
        );
    }

    #[test]
    fn t09_t13_reconciled_cashflow_gets_new_version_for_all_replay_jobs() {
        let mut body = json!({
            "action":"backtest","idempotency_key":"funding-v2-proof",
            "instruments":["BTC-USDT-SWAP"],"timeframe_ms":60000,
            "start_ms":0,"end_ms":6000000,"strategy_id":"ema_cross_v1",
            "parameters":{"fast":2,"slow":4},
            "costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,
                "funding_mode":"zero_assumption"},
            "data_mode":"counterfactual"
        });
        let previous: ResearchRequest = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(
            research_job_versions(&previous),
            (
                "analytics/518.6.lossless-float-replay-inputs-v1",
                "analytics/semantic/518.6.lossless-float-replay-inputs-v1"
            )
        );
        body["costs"]["funding_mode"] = json!("observed");
        let migrated: ResearchRequest = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(
            research_job_versions(&migrated),
            (
                "analytics/518.6.lossless-float-replay-inputs-v1",
                "analytics/semantic/518.6.lossless-float-replay-inputs-v1"
            )
        );
        body["action"] = json!("grid");
        body["variants"] = json!([{"fast":2,"slow":4}]);
        body.as_object_mut().unwrap().remove("parameters");
        let grid: ResearchRequest = serde_json::from_value(body).unwrap();
        assert_eq!(
            research_job_versions(&grid),
            research_job_versions(&migrated)
        );
    }

    #[test]
    fn partial_batch_aggregates_only_completed_exact_same_currency_pnl() {
        let rows = vec![
            json!({"state":"completed","quote_currency":"USDT","summary":{"pnl_exact":"1.25"}}),
            json!({"state":"failed","reason_code":"UNSUPPORTED_INVERSE_CONTRACT"}),
            json!({"state":"completed","quote_currency":"USDT","summary":{"pnl_exact":"-0.25"}}),
        ];
        let result = independent_replay_currency_totals(&rows).unwrap();
        assert_eq!(result["completed_contributors"], 2);
        assert_eq!(result["by_quote_currency"][0]["currency"], "USDT");
        assert_eq!(result["by_quote_currency"][0]["net_pnl_exact"], "1");
        assert_eq!(
            result["by_quote_currency"][0]["independent_replay_count"],
            2
        );
        assert!(result["portfolio_drawdown"].is_null());
        assert!(result["cross_currency_total"].is_null());
        let mut invalid = rows;
        invalid[0]["quote_currency"] = Value::Null;
        assert_eq!(
            independent_replay_currency_totals(&invalid).unwrap_err(),
            "REPLAY_CURRENCY_MISSING"
        );
        invalid[0]["quote_currency"] = json!("USDT");
        invalid[0]["summary"]["pnl_exact"] = json!("invalid");
        assert_eq!(
            independent_replay_currency_totals(&invalid).unwrap_err(),
            "INVALID_EXACT_AMOUNT"
        );
    }

    #[test]
    fn t09_t13_audited_batch_reconciles_gross_fees_funding_and_currency() {
        let audited = |currency: &str,
                       gross: &str,
                       fees: &str,
                       funding_cost: &str,
                       income: &str,
                       net: &str| {
            json!({"state":"completed","quote_currency":currency,
                "summary":{"pnl_exact":net},
                "economic_audit":{"settlement_currency":currency,
                    "gross_exact":gross,"fees_exact":fees,
                    "funding_cost_exact":funding_cost,
                    "funding_income_exact":income,"net_exact":net}})
        };
        let rows = vec![
            audited("USDT", "3", "0.1", "0.2", "-0.2", "2.7"),
            audited("USD", "1", "0", "0", "0", "1"),
            audited("USDT", "-1", "0.1", "-0.2", "0.2", "-0.9"),
        ];
        let result = independent_replay_currency_totals(&rows).unwrap();
        assert_eq!(result["cashflow_quality"], "reconciled_from_replay_ledger");
        assert_eq!(result["by_quote_currency"].as_array().unwrap().len(), 2);
        assert_eq!(result["cross_currency_total"], Value::Null);
        assert_eq!(
            result["cashflow_by_settlement_currency"][1],
            json!({
                "currency":"USDT","contributors":2,
                "gross_exact":"2","fees_exact":"0.2",
                "funding_cost_exact":"0","net_exact":"1.8"
            })
        );
        let mut forged = rows;
        forged[0]["economic_audit"]["funding_income_exact"] = json!("0.2");
        assert_eq!(
            independent_replay_currency_totals(&forged).unwrap_err(),
            "REPLAY_ECONOMIC_AUDIT_FUNDING_SIGN_MISMATCH"
        );
    }

    #[test]
    fn pair_a3c3_versions_are_distinct_from_legacy_and_each_other() {
        let port = JointPinnedPort {
            instrument: "ETH-USDT".into(),
            timeframe_ms: 300_000,
            start_ms: 0,
            end_ms: 300_000 * 300,
            artifact_id: "f".repeat(64),
        };
        let request = |model| ResearchRequest::PairResidualStudy {
            idempotency_key: "version-identity".into(),
            primary: port.clone(),
            secondary: port.clone(),
            model,
            data_mode: ResearchDataMode::Counterfactual,
        };
        let legacy = research_job_versions(&request(
            PairResidualModel::ExpandingWalkForwardReturnOlsV1 {
                train_fraction_bps: 7_000,
                folds: 2,
            },
        ));
        let sensitivity =
            research_job_versions(&request(PairResidualModel::SensitivityWalkForwardV1 {
                fraction_start_bps: 6_000,
                fraction_step_bps: 1_000,
                fraction_count: 2,
                folds_start: 2,
                folds_count: 2,
            }));
        let lagged = research_job_versions(&request(PairResidualModel::LaggedReturnOlsV1 {
            train_fraction_bps: 7_000,
        }));
        assert_ne!(legacy, sensitivity);
        assert_ne!(legacy, lagged);
        assert_ne!(sensitivity, lagged);
        assert_ne!(sensitivity.0, "analytics/448.1");
        assert_ne!(lagged.0, "analytics/448.1");
        assert!(sensitivity.1.contains("independent-unranked"));
        assert!(lagged.1.contains("prior-closed-bar"));
    }
}
