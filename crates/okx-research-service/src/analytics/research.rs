use super::*;
use okx_strategy_core::query_plan::CompositionRevisions;
use tracing::Instrument;

fn research_job_versions(request: &ResearchRequest) -> (&'static str, &'static str) {
    match request {
        ResearchRequest::DatedBacktest { .. } => (
            "analytics/684.dated-backtest-v3",
            "analytics/semantic/684.dated-shared-cash-v3",
        ),
        ResearchRequest::MixedBacktest { .. } => (
            "analytics/684.mixed-v3",
            "analytics/semantic/684.mixed-shared-cash-v3",
        ),
        ResearchRequest::LinearBacktest { .. } => (
            "analytics/684.linear-v3",
            "analytics/semantic/684.linear-variation-cash-v3",
        ),
        ResearchRequest::BasketBacktest { .. } => (
            "analytics/684.basket-v3",
            "analytics/semantic/684.shared-cash-portfolio-v3",
        ),
        ResearchRequest::HypothesisFamily { .. } => (
            "analytics/667.hypothesis-family-v2",
            "analytics/semantic/667.frozen-hypothesis-family-v2",
        ),
        ResearchRequest::HypothesisStudy { .. } => (
            "analytics/684.hypothesis-v4",
            "analytics/semantic/684.purged-horizon-conditional-outcome-v4",
        ),
        ResearchRequest::MultivariateStudy { .. } => (
            "analytics/684.multivariate-v3",
            "analytics/semantic/684.native-grid-causal-composition-v3",
        ),
        ResearchRequest::EventStudy { .. } => (
            "analytics/684.event-study-v3",
            "analytics/semantic/684.closed-condition-endpoint-distribution-v3",
        ),
        ResearchRequest::DatedSource { .. } => (
            "analytics/684.dated-source-v1",
            "analytics/semantic/684.dated-source-capture-v1",
        ),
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
            "analytics/684.p1a2.two-native-graph-v3",
            "analytics/semantic/684.p1a2.two-native-graph-v3",
        ),
        ResearchRequest::JointGatePortfolioBacktest { .. } => (
            "analytics/684.p1d1.joint-gate-spot-portfolio-v3",
            "analytics/semantic/684.p1d1.strict-null-joint-gate-shared-cash-next-open-v3",
        ),
        ResearchRequest::PortfolioBacktest {
            validation: Some(_),
            ..
        } => (
            "analytics/684.p1c1.spot-portfolio-validation-v3",
            "analytics/semantic/684.p1c1.frozen-train-selection-multifold-stress-v3",
        ),
        ResearchRequest::PortfolioBacktest { .. } => (
            "analytics/684.p1b1.spot-portfolio-v3",
            "analytics/semantic/684.p1b1.shared-cash-next-open-oos-v3",
        ),
        ResearchRequest::PortfolioAnchorTransfer { .. } => (
            "analytics/684.p1c2.spot-portfolio-anchor-transfer-v2",
            "analytics/semantic/684.p1c2.frozen-anchor-native-target-replay-v2",
        ),
        ResearchRequest::JointAnalysis { .. } => (
            "analytics/684.p1a1.joint-pinned-v1",
            "analytics/semantic/684.p1a1.joint-pinned-v1",
        ),
        ResearchRequest::GraphBacktest {
            input: GraphBacktestInput::PinnedDataset { .. },
            ..
        } => (
            "analytics/518.9.graph-pinned-v3",
            "analytics/semantic/518.9.graph-pinned-v3",
        ),
        ResearchRequest::GraphBacktest { .. } => (
            "analytics/518.8.graph-single-oos-v3",
            "analytics/semantic/518.8.graph-single-oos-v3",
        ),
        ResearchRequest::GraphGrid { .. } => (
            "analytics/537.graph-grid-train-selection-v4",
            "analytics/semantic/537.graph-grid-common-train-only-v4",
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
    pub(super) async fn submit(
        &self,
        request: ResearchRequest,
    ) -> Result<Value, CompositionAdmissionError> {
        self.submit_with_named(request, None).await
    }

    /// Native service entry for the future typed Research wire adapter. The
    /// job catalog, resource gate, cancellation and result path are shared.
    pub async fn submit_pinned_named_graph(
        &self,
        idempotency_key: String,
        request: named_graph::PinnedNamedGraphBacktestSpec,
    ) -> Result<Value, String> {
        self.submit_pinned_named_graph_typed(idempotency_key, request)
            .await
            .map_err(Into::into)
    }

    pub(super) async fn submit_pinned_named_graph_typed(
        &self,
        idempotency_key: String,
        request: named_graph::PinnedNamedGraphBacktestSpec,
    ) -> Result<Value, CompositionAdmissionError> {
        let (execution, named) = self
            .cpu
            .run(Default::default(), move |_| {
                Ok(named_graph::prepare_job_input(idempotency_key, request))
            })
            .await??;
        self.submit_with_named(execution, Some(NamedHistoricalJob::Backtest(named)))
            .await
    }

    pub async fn submit_pinned_named_grid(
        &self,
        idempotency_key: String,
        request: named_graph::PinnedNamedGraphGridSpec,
    ) -> Result<Value, String> {
        self.submit_pinned_named_grid_typed(idempotency_key, request)
            .await
            .map_err(Into::into)
    }

    pub(super) async fn submit_pinned_named_grid_typed(
        &self,
        idempotency_key: String,
        request: named_graph::PinnedNamedGraphGridSpec,
    ) -> Result<Value, CompositionAdmissionError> {
        let (execution, named) = self
            .cpu
            .run(Default::default(), move |_| {
                Ok(named_graph::prepare_grid_job_input(
                    idempotency_key,
                    request,
                ))
            })
            .await??;
        self.submit_with_named(execution, Some(NamedHistoricalJob::Grid(named)))
            .await
    }

    pub async fn submit_pinned_named_portfolio(
        &self,
        idempotency_key: String,
        request: named_portfolio::PinnedNamedPortfolioSpec,
    ) -> Result<Value, String> {
        self.submit_pinned_named_portfolio_typed(idempotency_key, request)
            .await
            .map_err(Into::into)
    }

    pub(super) async fn submit_pinned_named_portfolio_typed(
        &self,
        idempotency_key: String,
        request: named_portfolio::PinnedNamedPortfolioSpec,
    ) -> Result<Value, CompositionAdmissionError> {
        let (execution, named) = self
            .cpu
            .run(Default::default(), move |_| {
                Ok(named_portfolio::prepare_job_input(idempotency_key, request))
            })
            .await??;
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
    ) -> Result<Value, CompositionAdmissionError> {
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
            } | ResearchRequest::EventStudy {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::MultivariateStudy {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::DatedBacktest {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::MixedBacktest {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::LinearBacktest {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::BasketBacktest {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::HypothesisStudy {
                data_mode: ResearchDataMode::HistoricalObserved,
                ..
            } | ResearchRequest::HypothesisFamily {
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
        if let ResearchRequest::DatedSource { operation, .. } = &request {
            let operation = operation.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    dated_sources::preflight(&store, &operation)
                })
                .await?;
        }
        if let ResearchRequest::EventStudy { dataset, study, .. } = &request {
            let dataset = dataset.clone();
            let study = study.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    Ok(event_study::preflight(&store, &dataset, &study))
                })
                .await??;
        }
        if let ResearchRequest::MultivariateStudy { study, .. } = &request {
            let study = study.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    Ok(multivariate::preflight(&store, &study))
                })
                .await??;
        }
        if let ResearchRequest::DatedBacktest { study, .. } = &request {
            let study = study.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    dated_backtest::preflight(&store, &study)
                })
                .await?;
        }
        if let ResearchRequest::MixedBacktest { study, .. } = &request {
            let study = study.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    linear_backtest::mixed_preflight(&store, &study)
                })
                .await?;
        }
        if let ResearchRequest::LinearBacktest { study, .. } = &request {
            let study = study.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    linear_backtest::preflight(&store, &study)
                })
                .await?;
        }
        if let ResearchRequest::BasketBacktest { study, .. } = &request {
            let study = study.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    basket_backtest::preflight(&store, &study)
                })
                .await?;
        }
        if let ResearchRequest::HypothesisStudy { study, .. } = &request {
            let study = study.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    Ok(hypothesis::preflight(&store, &study))
                })
                .await??;
        }
        if let ResearchRequest::HypothesisFamily { study, .. } = &request {
            let study = study.clone();
            let store = self.artifacts.clone();
            self.cpu
                .run(Default::default(), move |_| {
                    Ok(hypothesis::preflight_family(&store, &study))
                })
                .await??;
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
                okx_research::graph_signal::preflight_graph_sources_typed(graph_signal, bars)?;
            let policy = replay::graph_oos_policy(
                usize::try_from(bars).map_err(|_| "graph_oos.range:RESOURCE_LIMIT")?,
                warmup,
            )?;
            // Train and holdout are scored with separate ledgers. Budget the
            // combined causal prefix work before job admission/source I/O.
            let replay_bars = bars
                .checked_add(policy.split_index as u64)
                .ok_or("graph_oos.range:RESOURCE_LIMIT")?;
            okx_research::graph_signal::preflight_graph_sources_typed(graph_signal, replay_bars)?;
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
            let admission = okx_research::graph_grid::preflight_graph_grid_typed(
                graph_signal,
                variants,
                range.expected_bars,
            )?;
            for (index, candidate) in admission.candidates().iter().enumerate() {
                let (_, sources) =
                    okx_research::graph_signal::preflight_graph_sources_closed_typed(
                        candidate.graph(),
                        range.expected_bars,
                    )
                    .map_err(|error| error.at_variant(index))?;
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
                let (_, sources) =
                    okx_research::graph_signal::preflight_graph_sources_closed_typed(
                        graph,
                        range.expected_bars,
                    )
                    .map_err(|error| error.at_port(index))?;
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
                let (needed, sources) =
                    okx_research::graph_signal::preflight_graph_sources_closed_typed(
                        graph,
                        range.expected_bars,
                    )
                    .map_err(|error| error.at_port(index))?;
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
                "analytics/537.pinned-named-graph-v2",
                &request,
                &named.request,
            )),
            Some(NamedHistoricalJob::Grid(named)) => okx_research::canonical_sha256(&(
                "analytics/537.pinned-named-grid-v2",
                &request,
                &named.request,
            )),
            Some(NamedHistoricalJob::Portfolio(named)) => okx_research::canonical_sha256(&(
                "analytics/537.pinned-named-portfolio-v3",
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
            | ResearchRequest::DatedSource {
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
            | ResearchRequest::EventStudy {
                idempotency_key, ..
            }
            | ResearchRequest::MultivariateStudy {
                idempotency_key, ..
            }
            | ResearchRequest::HypothesisStudy {
                idempotency_key, ..
            }
            | ResearchRequest::HypothesisFamily {
                idempotency_key, ..
            }
            | ResearchRequest::MixedBacktest {
                idempotency_key, ..
            }
            | ResearchRequest::DatedBacktest {
                idempotency_key, ..
            }
            | ResearchRequest::LinearBacktest {
                idempotency_key, ..
            }
            | ResearchRequest::BasketBacktest {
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
                "analytics/semantic/537.pinned-named-graph-v2",
                semantic,
                &named.request,
            )),
            Some(NamedHistoricalJob::Grid(named)) => okx_research::canonical_sha256(&(
                "analytics/semantic/537.pinned-named-grid-v2",
                semantic,
                &named.request,
            )),
            Some(NamedHistoricalJob::Portfolio(named)) => okx_research::canonical_sha256(&(
                "analytics/semantic/537.pinned-named-portfolio-v3",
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
                    if matches!(&request, ResearchRequest::DatedSource { .. }) {
                        return this.execute_dated_source(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::PinDataset { .. }) {
                        return this.execute_pin_dataset(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::EventStudy { .. }) {
                        return this.execute_event_study(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::MultivariateStudy { .. }) {
                        return this.execute_multivariate_study(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::DatedBacktest { .. }) {
                        return this.execute_dated_backtest(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::MixedBacktest { .. }) {
                        return this.execute_mixed_backtest(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::LinearBacktest { .. }) {
                        return this.execute_linear_backtest(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::BasketBacktest { .. }) {
                        return this.execute_basket_backtest(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::HypothesisFamily { .. }) {
                        return this.execute_hypothesis_family(request, cancel.clone()).await;
                    }
                    if matches!(&request, ResearchRequest::HypothesisStudy { .. }) {
                        return this.execute_hypothesis_study(request, cancel.clone()).await;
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
                    while let Some((index, instrument, outcome)) = work.next().await {
                        if cancel.load(Ordering::Acquire) {
                            return Err("CANCELLED".into());
                        }
                        let store = this.artifacts.clone();
                        let producer = this.producer.clone();
                        let previous_rows = rows;
                        let (next_rows, manifest) = this.cpu.run(cancel.clone(), move |_| {
                            let mut rows = previous_rows;
                            let row = match outcome {
                                Ok(artifact) => {
                                    let id = ArtifactId::try_from(artifact)
                                        .map_err(|error| error.to_string())?;
                                    let result: ReplayManifest =
                                        super::result::read_bounded_evidence(&store, &id)?;
                                    let experiment_id = result.experiment_artifact.as_ref()
                                        .ok_or("REPLAY_EXPERIMENT_MISSING")?;
                                    let experiment: ExperimentInputs =
                                        super::result::read_bounded_evidence(&store, experiment_id)?;
                                    if experiment.instrument != instrument
                                        || experiment.economic_basis.instrument_id() != instrument
                                    {
                                        return Err("REPLAY_ECONOMIC_INSTRUMENT_MISMATCH".into());
                                    }
                                    experiment.validate()?;
                                    let quote = experiment.economic_basis.quote_currency();
                                    let product = match &experiment.economic_basis {
                                        EconomicBasis::Spot(_) => BatchProduct::Spot,
                                        EconomicBasis::LinearSwap(_) => BatchProduct::LinearSwap,
                                    };
                                    okx_research::economics::QuoteAmount::parse_exact(
                                        quote, &result.summary.pnl_exact,
                                    )?;
                                    let audit = result.economic_audit
                                        .ok_or("REPLAY_ECONOMIC_AUDIT_MISSING")?;
                                    if audit.schema != okx_research::economic_audit::REPLAY_ECONOMIC_AUDIT_VERSION
                                        || audit.settlement_currency != quote
                                        || audit.result_hash != result.hash
                                        || audit.dataset_hash != result.dataset_hash
                                        || audit.net_exact != result.summary.pnl_exact
                                        || experiment.dataset_artifact != result.dataset_artifact
                                        || experiment.code_version != result.code_version
                                    {
                                        return Err("REPLAY_ECONOMIC_AUDIT_MISMATCH".into());
                                    }
                                    BatchInstrument::Completed(Box::new(BatchCompleted {
                                        index,
                                        instrument,
                                        artifact: id,
                                        quote_currency: quote.into(),
                                        product,
                                        summary: result.summary,
                                        economic_audit: audit,
                                        dataset_hash: result.dataset_hash,
                                        grid: result.grid,
                                        trades_cursor: format!("instrument:{index}:0"),
                                    }))
                                }
                                Err(error) => BatchInstrument::Failed(BatchFailed {
                                    index,
                                    instrument,
                                    reason_code: jobs::job_diagnostics::safe_reason(&error).to_owned(),
                                }),
                            };
                            rows.push(row);
                            rows.sort_by_key(BatchInstrument::index);
                            BatchManifest::publish(&store, producer, rows)
                        }).await?;
                        rows = next_rows;
                        this.jobs
                            .update_async(hash.clone(), jobs::State::Running, Some(manifest), None)
                            .await?;
                    }
                    // Exhausted source failures have a diagnostic artifact,
                    // not a successful research result. Preserve its last
                    // immutable root in the FAILED job for bounded summary
                    // and export, while never reporting completed/100%.
                    if rows.iter().all(|row| row.completed().is_none()) {
                        let retryable = rows.iter().all(|row| {
                            matches!(row, BatchInstrument::Failed(failure)
                                if failure.reason_code == "MARKET_SOURCE_RETRYABLE")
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
            let source_evidence = ReferenceCapture {
                schema: ReferenceCaptureSchema::V1,
                instrument: instruments[0].clone(),
                raw_body: reference.raw_body,
                reference_generation: reference.reference_generation,
                acquired_at_ms: reference.acquired_at_ms,
                contract_type: reference.instrument.contract_type,
                contract_value: reference.instrument.contract_value,
                contract_value_currency: reference.instrument.contract_value_currency,
                settle_currency: reference.instrument.settle_currency,
            };
            let basis = EconomicBasis::linear(contract, &source_evidence, source_hash);
            (
                Mechanics::Linear {
                    contract_multiplier: multiplier,
                },
                basis,
                Some(source_evidence),
            )
        } else if instruments[0].split('-').count() == 2 {
            let pair = okx_research::economics::SpotPair::from_instrument(&instruments[0])?;
            (Mechanics::Spot, EconomicBasis::spot(pair), None)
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
                economic_basis.set_spot_funding_policy()?;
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
                economic_basis.set_funding_alignment(FundingAlignment::from_allocation(
                    &allocation,
                    capture_hash.clone(),
                ))?;
                funding_capture = Some(FundingCapture {
                    schema: FundingCaptureSchema::V1,
                    instrument: instruments[0].clone(),
                    source: FundingSource::OkxFundingHistory,
                    start_ms: start,
                    end_exclusive_ms: funding_end,
                    rate_basis: FundingRateBasis::RealizedSettlementRate,
                    events: funding,
                    normalized_capture_hash: capture_hash,
                });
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
        let artifact = self
            .cpu
            .run(cancel.clone(), move |c| {
                let cancelled = || c.load(Ordering::Acquire);
                let dataset = if let Some(id) = &pinned_dataset_id {
                    // Reuse the original immutable input identity; never
                    // copy candle pages into an unrelated new dataset.
                    id.clone()
                } else {
                    let mut chunks = Vec::new();
                    let mut digest =
                        okx_research::strategy_registry::ChunkedDataHash::new(bars.len());
                    for chunk in bars.chunks(4096) {
                        if cancelled() {
                            return Err("CANCELLED".into());
                        }
                        digest.update(chunk)?;
                        chunks.push(
                            ArtifactId::try_from(
                                store.publish_evidence(&chunk).map_err(|e| e.to_string())?.0,
                            )
                            .map_err(|e| e.to_string())?,
                        );
                    }
                    let dataset_hash = digest.finish()?;
                    let volume_unit = if economic_basis.product() == "spot" {
                        "base_asset"
                    } else {
                        "contracts"
                    };
                    store
                        .publish_evidence(&pinned_dataset::DatasetManifest {
                            schema: pinned_dataset::DATASET_SCHEMA.into(),
                            instrument: instruments[0].clone(),
                            timeframe_ms: ms,
                            start_ms: start,
                            end_ms: end,
                            chunks,
                            bar_count: bars.len(),
                            dataset_hash,
                            bar_time_basis: "utc_open_ms".into(),
                            volume_unit: volume_unit.into(),
                            source: pinned_dataset::DatasetSource::candles(
                                execution.costs.observed_funding,
                            ),
                            economic_basis: economic_basis.clone(),
                        })
                        .map_err(|e| e.to_string())?
                        .0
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
                    let id = store
                        .publish_evidence(&reference_capture)
                        .map_err(|e| e.to_string())?
                        .0;
                    economic_basis.bind_reference_capture(id)?;
                }
                if let Some(funding_capture) = funding_capture {
                    let id = store
                        .publish_evidence(&funding_capture)
                        .map_err(|e| e.to_string())?
                        .0;
                    economic_basis.bind_funding_capture(id)?;
                }
                let settlement_currency = economic_basis.quote_currency().to_owned();
                let mut experiment_inputs = ExperimentInputs {
                    schema: ExperimentSchema::V1,
                    dataset_artifact: ArtifactId::try_from(dataset.clone())
                        .map_err(|e| e.to_string())?,
                    instrument: instruments[0].clone(),
                    requested_range: EvidenceRange {
                        start_ms: start,
                        end_ms: end,
                    },
                    effective_range: EvidenceRange::from_bars(&bars, ms)?,
                    bar_count: bars.len(),
                    timeframe_ms: ms,
                    code_version: replay::CAUSAL_REPLAY_VERSION.into(),
                    producer: producer.clone(),
                    spec: spec.clone(),
                    variants: variants.clone(),
                    selection_policy: policy,
                    economic_basis,
                    result_role: ExperimentRole::CounterfactualResearchOnly,
                    graph_input: pinned_dataset_id.as_ref().map(|_| {
                        GraphBacktestInput::PinnedDataset {
                            artifact_id: dataset.clone(),
                        }
                    }),
                    graph_spec: graph_spec.clone(),
                    operation_revisions: graph_spec
                        .as_ref()
                        .map(|spec| CompositionRevisions::capture([&spec.graph.graph])),
                    graph_warmup_bars: graph_warmup,
                    graph_oos_policy,
                    named_graph_evidence: None,
                    graph_grid_input: None,
                    variant_id: None,
                    variant_graph_hash: None,
                };
                // Named experiments bind the final authored receipt before publication.
                let experiment = if named.is_none() {
                    Some(experiment_inputs.publish(&store)?)
                } else {
                    None
                };
                let (result, grid, graph_oos, score_start) = if let Some(graph) = &graph_spec {
                    let warmup = graph_warmup.ok_or("GRAPH_WARMUP_MISSING")?;
                    let oos = replay::graph_oos(&bars, graph, &cancelled)?;
                    if let Some(named) = &named {
                        experiment_inputs.named_graph_evidence = Some(named.evidence(&oos)?);
                    }
                    let split = oos.policy.split_index;
                    let train_audit = okx_research::economic_audit::audit_graph_replay(
                        &bars[..split],
                        &execution,
                        &oos.train,
                        &settlement_currency,
                        warmup,
                        split,
                        &cancelled,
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
                    (oos.test, None, Some(graph_oos), split)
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
                if pinned_dataset_hash
                    .as_deref()
                    .is_some_and(|expected| expected != result.dataset_hash)
                {
                    return Err("PINNED_DATASET_INVALID".into());
                }
                let audit = okx_research::economic_audit::audit_graph_replay(
                    &bars,
                    &execution,
                    &result,
                    &settlement_currency,
                    score_start,
                    bars.len(),
                    &cancelled,
                )?;
                let experiment = match experiment {
                    Some(id) => id,
                    None => experiment_inputs.publish(&store)?,
                };
                publish_replay(
                    &store,
                    &result,
                    &dataset,
                    ReplayPublication {
                        grid,
                        graph_oos,
                        experiment: Some(&experiment),
                        graph_signal: graph_spec.as_ref().map(|spec| &spec.graph),
                        economic_audit: Some(audit),
                        producer: producer.as_ref(),
                    },
                    &cancelled,
                )
            })
            .await?;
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

    use super::super::artifact_job_fixtures::audited_batch_row;

    #[test]
    fn partial_batch_aggregates_only_completed_exact_same_currency_pnl() {
        let mut rows = vec![
            audited_batch_row(0, "USDT", "1.25", "0", "0", "0", "1.25"),
            BatchInstrument::Failed(BatchFailed {
                index: 1,
                instrument: "BTC-USD-SWAP".into(),
                reason_code: "UNSUPPORTED_INVERSE_CONTRACT".into(),
            }),
            audited_batch_row(2, "USDT", "-0.25", "0", "0", "0", "-0.25"),
        ];
        let result = json!(BatchEconomicTotals::from_rows(&rows).unwrap());
        assert_eq!(result["completed_contributors"], 2);
        assert_eq!(result["by_quote_currency"][0]["currency"], "USDT");
        assert_eq!(result["by_quote_currency"][0]["net_pnl_exact"], "1");
        assert_eq!(
            result["by_quote_currency"][0]["independent_replay_count"],
            2
        );
        assert!(result["portfolio_drawdown"].is_null());
        assert!(result["cross_currency_total"].is_null());
        if let BatchInstrument::Completed(row) = &mut rows[0] {
            row.quote_currency.clear();
        }
        assert_eq!(
            BatchEconomicTotals::from_rows(&rows).err().as_deref(),
            Some("INVALID_CURRENCY")
        );
        if let BatchInstrument::Completed(row) = &mut rows[0] {
            row.quote_currency = "USDT".into();
            row.summary.pnl_exact = "invalid".into();
        }
        assert_eq!(
            BatchEconomicTotals::from_rows(&rows).err().as_deref(),
            Some("INVALID_EXACT_AMOUNT")
        );
    }

    #[test]
    fn t09_t13_audited_batch_reconciles_gross_fees_funding_and_currency() {
        let mut rows = vec![
            audited_batch_row(0, "USDT", "3", "0.1", "0.2", "-0.2", "2.7"),
            audited_batch_row(1, "USD", "1", "0", "0", "0", "1"),
            audited_batch_row(2, "USDT", "-1", "0.1", "-0.2", "0.2", "-0.9"),
        ];
        let result = json!(BatchEconomicTotals::from_rows(&rows).unwrap());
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
        if let BatchInstrument::Completed(row) = &mut rows[0] {
            row.economic_audit.funding_income_exact = "0.2".into();
        }
        assert_eq!(
            BatchEconomicTotals::from_rows(&rows).err().as_deref(),
            Some("REPLAY_ECONOMIC_AUDIT_FUNDING_SIGN_MISMATCH")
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
