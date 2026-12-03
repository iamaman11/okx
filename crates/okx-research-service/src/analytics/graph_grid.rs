//! Bounded graph-grid research over one verified immutable SPOT source.
//!
//! Each candidate is the existing causal graph replay, not a new evaluator.
//! Its result and exact inputs are published as independently inspectable
//! immutable artifacts. A separately SHA-pinned, train-only selection report
//! never consults the holdout summaries, nor changes trading authority.
use super::*;

impl AnalyticsService {
    pub(super) async fn execute_graph_grid(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
        named: Option<named_graph::NamedGridJobInput>,
        progress: Option<Arc<candidate_progress::Tracker>>,
    ) -> Result<String, String> {
        let ResearchRequest::GraphGrid {
            instruments,
            timeframe_ms,
            start_ms,
            end_ms,
            input: GraphBacktestInput::PinnedDataset { artifact_id },
            graph_signal,
            variants,
            fragment,
            costs,
            data_mode: ResearchDataMode::Counterfactual,
            seed,
            ..
        } = request
        else {
            return Err("GRAPH_GRID_REQUIRES_PINNED_COUNTERFACTUAL_INPUT".into());
        };
        let [instrument] = <[String; 1]>::try_from(instruments)
            .map_err(|_| "GRAPH_GRID_SINGLE_INSTRUMENT_REQUIRED")?;
        if !matches!(costs.funding_mode, FundingMode::ZeroAssumption) {
            return Err("GRAPH_GRID_FUNDING_SOURCE_UNAVAILABLE".into());
        }
        let store = self.artifacts.clone();
        let source_id = artifact_id.clone();
        let source_instrument = instrument.clone();
        let bounded_named = named.is_some();
        let pinned = self
            .cpu
            .run(cancel.clone(), move |_| {
                let expected = pinned_dataset::PinnedExpected {
                    instrument: &source_instrument,
                    timeframe_ms,
                    start_ms,
                    end_ms,
                };
                if bounded_named {
                    let dataset = pinned_dataset::load_pinned_graph_dataset(
                        &store, &source_id, &expected, 10_000,
                    )?;
                    if dataset.metadata.bar_count as u64 != (end_ms - start_ms) / timeframe_ms {
                        return Err("PINNED_DATASET_MISMATCH".into());
                    }
                    Ok(dataset)
                } else {
                    pinned_dataset::load_pinned_dataset(&store, &source_id, &expected)
                }
            })
            .await?;
        if !matches!(pinned.metadata.mechanics, Mechanics::Spot) {
            return Err("GRAPH_GRID_SPOT_ONLY".into());
        }
        let bars = pinned.bars;
        let dataset_hash = pinned.metadata.dataset_hash;
        let dataset_id = pinned.metadata.dataset_id;
        let economic_basis = pinned.metadata.economic_basis;
        let store = self.artifacts.clone();
        let producer = self.producer.clone();
        self.cpu
            .run(cancel, move |token| {
                let cancelled = || token.load(Ordering::Acquire);
                let admission = okx_research::graph_grid::preflight_graph_grid(
                    &graph_signal,
                    &variants,
                    bars.len() as u64,
                )?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let execution = replay::ReplayExecution {
                    mechanics: Mechanics::Spot,
                    costs: Costs {
                        maker_fee_bps: costs.maker_fee_bps,
                        taker_fee_bps: costs.taker_fee_bps,
                        slippage_bps: costs.slippage_bps,
                        observed_funding: false,
                    },
                    timeframe_ms,
                    historical_observed: false,
                    historical_rules: false,
                    historical_fees: false,
                    seed,
                    stop_fraction: None,
                    take_profit_fraction: None,
                };
                let quote_currency = economic_basis.quote_currency().to_owned();
                let result = okx_research::graph_grid::run_graph_grid_with_observer(
                    &bars,
                    &execution,
                    &admission,
                    &cancelled,
                    &|value| {
                        if let Some(tracker) = &progress {
                            tracker.observe(0, value);
                        }
                    },
                )?;
                let grid_recipe = contracts::GraphGridInputs {
                    schema: contracts::GraphGridInputSchema::V2,
                    dataset_artifact: ArtifactId::try_from(dataset_id.as_str())
                        .map_err(|error| error.to_string())?,
                    instrument: instrument.clone(),
                    timeframe_ms,
                    range: EvidenceRange { start_ms, end_ms },
                    dataset_hash: dataset_hash.clone(),
                    graph_signal: graph_signal.clone(),
                    variants: variants.clone(),
                    fragment: fragment.clone(),
                    execution: execution.clone(),
                    selection: contracts::GraphGridSelection::TrainOnlyCommonWindowSharpe,
                    historical_publication_time_verified: false,
                    trading_authority: false,
                    named_grid_recipe: named.as_ref().map(|named| named.request.clone()),
                };
                let grid_input = store
                    .publish_evidence(&grid_recipe)
                    .map_err(|error| error.to_string())?
                    .0;

                let mut rows = Vec::with_capacity(result.candidates.len());
                let mut leaf_ids = Vec::with_capacity(result.candidates.len());
                for candidate in result.candidates {
                    if cancelled() {
                        return Err("CANCELLED".into());
                    }
                    let spec = replay::GraphReplaySpec {
                        graph: candidate.graph.clone(),
                        execution: execution.clone(),
                    };
                    let oos = candidate.oos;
                    let split = oos.policy.split_index;
                    let train_audit = okx_research::economic_audit::audit_graph_replay(
                        &bars[..split],
                        &execution,
                        &oos.train,
                        &quote_currency,
                        candidate.warmup,
                        split,
                        &cancelled,
                    )?;
                    let holdout_audit = okx_research::economic_audit::audit_graph_replay(
                        &bars,
                        &execution,
                        &oos.test,
                        &quote_currency,
                        split,
                        bars.len(),
                        &cancelled,
                    )?;
                    if oos.test.dataset_hash != dataset_hash {
                        return Err("PINNED_DATASET_INVALID".into());
                    }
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
                            start_ms: bars[candidate.warmup].time,
                            end_ms: bars[split].time,
                        },
                        holdout_range: EvidenceRange {
                            start_ms: bars[split].time,
                            end_ms,
                        },
                        selection: "predeclared_graph_no_optimization".into(),
                        historical_observed: false,
                    };
                    let experiment_inputs = ExperimentInputs {
                        schema: ExperimentSchema::V1,
                        dataset_artifact: ArtifactId::try_from(dataset_id.clone())
                            .map_err(|e| e.to_string())?,
                        instrument: instrument.clone(),
                        requested_range: EvidenceRange { start_ms, end_ms },
                        effective_range: EvidenceRange::from_bars(&bars, timeframe_ms)?,
                        bar_count: bars.len(),
                        timeframe_ms,
                        code_version: replay::CAUSAL_REPLAY_VERSION.into(),
                        producer: producer.clone(),
                        spec: None,
                        variants: vec![],
                        selection_policy: None,
                        economic_basis: economic_basis.clone(),
                        result_role: ExperimentRole::CounterfactualResearchOnly,
                        graph_input: Some(GraphBacktestInput::PinnedDataset {
                            artifact_id: dataset_id.clone(),
                        }),
                        graph_spec: Some(spec),
                        graph_warmup_bars: Some(candidate.warmup),
                        graph_oos_policy: Some(oos.policy),
                        named_graph_evidence: named
                            .as_ref()
                            .map(|named| named.candidate_evidence(&candidate.id, &graph_signal, &oos))
                            .transpose()?,
                        graph_grid_input: Some(
                            ArtifactId::try_from(grid_input.clone()).map_err(|e| e.to_string())?,
                        ),
                        variant_id: Some(candidate.id.clone()),
                        variant_graph_hash: Some(candidate.graph_hash.clone()),
                    };
                    let experiment = experiment_inputs.publish(&store)?;
                    let leaf = publish_replay(
                        &store,
                        &oos.test,
                        &dataset_id,
                        ReplayPublication {
                            grid: None,
                            graph_oos: Some(graph_oos),
                            experiment: Some(&experiment),
                            graph_signal: Some(&candidate.graph),
                            economic_audit: Some(holdout_audit),
                            producer: producer.as_ref(),
                        },
                        &cancelled,
                    )?;
                    let row = GraphGridRow {
                        variant_id: candidate.id,
                        graph_hash: ArtifactId::try_from(candidate.graph_hash).map_err(|e| e.to_string())?,
                        result_id: ArtifactId::try_from(leaf.as_str()).map_err(|e| e.to_string())?,
                        dataset_hash: ArtifactId::try_from(dataset_hash.as_str()).map_err(|e| e.to_string())?,
                        holdout: GraphGridWindow {
                            summary: oos.test.summary,
                            range: EvidenceRange { start_ms: bars[split].time, end_ms },
                        },
                        train: GraphGridWindow {
                            summary: oos.train.summary,
                            range: EvidenceRange { start_ms: bars[candidate.warmup].time, end_ms: bars[split].time },
                        },
                        semantic_reexecution_verified: false,
                        proof: GraphGridRowProof::VerifyOnExport,
                    };
                    row.validate()?;
                    rows.push(row);
                    leaf_ids.push(leaf);
                }
                let row_pages = rows.chunks(8).map(|chunk| {
                    store.publish_evidence(&chunk).map(|pair|pair.0)
                        .map_err(|error|error.to_string())
                }).collect::<Result<Vec<_>,String>>()?;
                // This is a DAG, not a cycle: the independent selection report
                // binds the immutable grid inputs and every candidate leaf and
                // row page; the root then references its content-addressed ID.
                // Selection was frozen in the pure engine before any holdout
                // replay. The persisted report deliberately has NO holdout
                // metric, even though descriptive holdout rows are available.
                let train = &result.selection;
                if train.common_train_start >= train.split_index
                    || train.split_index >= bars.len()
                {
                    return Err("GRAPH_GRID_TRAIN_SELECTION_INVALID".into());
                }
                let candidates = train.ranked.iter().map(|candidate| {
                    let position = rows.iter().position(|row| {
                        row.variant_id == candidate.variant_id
                            && row.graph_hash.as_str() == candidate.graph_hash
                    }).ok_or("GRAPH_GRID_TRAIN_SELECTION_INVALID")?;
                    Ok(json!({
                        "variant_id":candidate.variant_id,
                        "graph_hash":candidate.graph_hash,
                        "leaf_result":leaf_ids[position],
                        "sharpe":candidate.sharpe,
                        "turnover":candidate.turnover,
                        "trades":candidate.trades,
                        "train_result_hash":candidate.train_result_hash,
                        "eligible":candidate.eligible,
                        "rank":candidate.rank,
                    }))
                }).collect::<Result<Vec<_>,&str>>()?;
                let selected = train.selected_variant_id.as_ref().map(|id| {
                    candidates.iter().find(|candidate| candidate["variant_id"] == *id)
                        .map(|candidate| json!({
                            "variant_id":candidate["variant_id"],
                            "graph_hash":candidate["graph_hash"],
                            "leaf_result":candidate["leaf_result"],
                        }))
                        .ok_or("GRAPH_GRID_TRAIN_SELECTION_INVALID")
                }).transpose()?;
                let selection_artifact = store.publish_evidence(&json!({
                    "schema":"okx.research.graph-grid-train-selection/v1",
                    "grid_input_artifact":grid_input,
                    "dataset_artifact":dataset_id,
                    "dataset_hash":dataset_hash,
                    "row_pages":row_pages,
                    "variant_artifacts":leaf_ids,
                    "total_rows":rows.len(),
                    "declared_graph_cells":result.declared_cells,
                    "common_train":{
                        "start_index":train.common_train_start,
                        "start_ms":bars[train.common_train_start].time,
                        "split_index":train.split_index,
                        "end_ms":bars[train.split_index].time,
                        "train_dataset_hash":train.train_dataset_hash,
                        "score_policy":"sharpe_desc_turnover_asc_variant_id_asc",
                    },
                    "candidates":candidates,
                    "selected":selected,
                    "no_selection_reason":train.no_selection_reason,
                    "no_holdout_inputs_used":true,
                    "semantic_reexecution_verified":false,
                    "trading_authority":false,
                })).map_err(|error|error.to_string())?.0;
                store.publish_evidence(&json!({
                    "schema":"okx.research.graph-grid/v2",
                    "kind":"graph_grid",
                    "producer":producer,
                    "experiment_artifact":grid_input,
                    "dataset_artifact":dataset_id,
                    "dataset_hash":dataset_hash,
                    "row_pages":row_pages,
                    "variant_artifacts":leaf_ids,
                    "selection_artifact":selection_artifact,
                    "total_rows":rows.len(),
                    "declared_graph_cells":result.declared_cells,
                    "summary":{
                        "variants_completed":rows.len(),
                        "selection":"train_only_common_window_sharpe_v1",
                        "selected_variant_id":train.selected_variant_id,
                        "selection_warning":"exploratory_multiple_comparisons_not_statistical_significance",
                        "train_oos":"fixed_70_30",
                        "cross_variant_pnl_total":null,
                        "historical_publication_time_verified":false,
                    },
                    "trading_authority":false,
                })).map(|pair|pair.0).map_err(|error|error.to_string())
            })
            .await
    }
}
