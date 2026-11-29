//! Bounded graph-grid research over one verified immutable SPOT source.
//!
//! Each candidate is the existing causal graph replay, not a new evaluator.
//! Its result and exact inputs are published as independently inspectable
//! immutable artifacts; the parent job only indexes these results.
use super::*;

impl AnalyticsService {
    pub(super) async fn execute_graph_grid(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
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
        let pinned = self
            .cpu
            .run(cancel.clone(), move |_| {
                pinned_dataset::load_pinned_dataset(
                    &store,
                    &source_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &source_instrument,
                        timeframe_ms,
                        start_ms,
                        end_ms,
                    },
                )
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
                let quote_currency = economic_basis["quote_currency"]
                    .as_str()
                    .ok_or("REPLAY_CURRENCY_MISSING")?
                    .to_owned();
                let result = okx_research::graph_grid::run_graph_grid(
                    &bars,
                    &execution,
                    &admission,
                    &cancelled,
                )?;
                let grid_input = store
                    .publish_evidence(&json!({
                        "schema":"okx.research.graph-grid-input/v1",
                        "dataset_artifact":dataset_id,
                        "instrument":instrument,
                        "timeframe_ms":timeframe_ms,
                        "range":{"start_ms":start_ms,"end_ms":end_ms},
                        "dataset_hash":dataset_hash,
                        "graph_signal":graph_signal,
                        "variants":variants,
                        "fragment":fragment,
                        "execution":execution,
                        "selection":"predeclared_unranked_variants_no_holdout_selection",
                        "historical_publication_time_verified":false,
                        "trading_authority":false,
                    }))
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
                    let graph_oos = json!({
                        "schema":"okx.research.graph-oos/v1",
                        "policy":oos.policy,
                        "train":{
                            "summary":oos.train.summary,
                            "result_hash":oos.train.hash,
                            "dataset_hash":oos.train.dataset_hash,
                            "economic_audit":train_audit,
                        },
                        "holdout":{
                            "summary":oos.test.summary,
                            "result_hash":oos.test.hash,
                            "dataset_hash":oos.test.dataset_hash,
                        },
                        "train_range":{"start_ms":bars[candidate.warmup].time,
                            "end_ms":bars[split].time},
                        "holdout_range":{"start_ms":bars[split].time,"end_ms":end_ms},
                        "selection":"predeclared_graph_no_optimization",
                        "historical_observed":false,
                    });
                    let experiment = store.publish_evidence(&json!({
                        "schema":"okx.research.experiment-inputs/v1",
                        "dataset_artifact":dataset_id,
                        "instrument":instrument,
                        "requested_range":{"start_ms":start_ms,"end_ms":end_ms},
                        "effective_range":{"start_ms":bars.first().map(|bar|bar.time),
                            "end_ms":bars.last().map(|bar|bar.time+timeframe_ms)},
                        "bar_count":bars.len(),"timeframe_ms":timeframe_ms,
                        "code_version":replay::CAUSAL_REPLAY_VERSION,
                        "producer":producer,
                        "variants":[],
                        "graph_spec":spec,
                        "graph_warmup_bars":candidate.warmup,
                        "graph_oos_policy":oos.policy,
                        "economic_basis":economic_basis,
                        "graph_grid_input":grid_input,
                        "variant_id":candidate.id,
                        "variant_graph_hash":candidate.graph_hash,
                        "graph_input":{"kind":"pinned_dataset","artifact_id":dataset_id},
                        "result_role":"counterfactual_research_only",
                    })).map_err(|error|error.to_string())?.0;
                    let leaf = publish_replay(
                        &store,
                        &oos.test,
                        &dataset_id,
                        ReplayPublication {
                            grid: None,
                            graph_oos: Some(graph_oos),
                            experiment: Some(&experiment),
                            graph_signal: Some(&candidate.graph),
                            economic_audit: Some(json!(holdout_audit)),
                            producer: producer.as_ref(),
                        },
                        &cancelled,
                    )?;
                    rows.push(json!({
                        "variant_id":candidate.id,
                        "graph_hash":candidate.graph_hash,
                        "result_id":leaf,
                        "dataset_hash":dataset_hash,
                        "holdout":{"summary":oos.test.summary,
                            "range":{"start_ms":bars[split].time,"end_ms":end_ms}},
                        "train":{"summary":oos.train.summary,
                            "range":{"start_ms":bars[candidate.warmup].time,
                                "end_ms":bars[split].time}},
                        "semantic_reexecution_verified":false,
                        "proof":"verify_on_export_with_bounded_reexecution",
                    }));
                    leaf_ids.push(leaf);
                }
                let row_pages = rows.chunks(8).map(|chunk| {
                    store.publish_evidence(&chunk).map(|pair|pair.0)
                        .map_err(|error|error.to_string())
                }).collect::<Result<Vec<_>,String>>()?;
                store.publish_evidence(&json!({
                    "schema":"okx.research.graph-grid/v1",
                    "kind":"graph_grid",
                    "producer":producer,
                    "experiment_artifact":grid_input,
                    "dataset_artifact":dataset_id,
                    "dataset_hash":dataset_hash,
                    "row_pages":row_pages,
                    "variant_artifacts":leaf_ids,
                    "total_rows":rows.len(),
                    "declared_graph_cells":result.declared_cells,
                    "summary":{
                        "variants_completed":rows.len(),
                        "selection":"predeclared_unranked_variants_no_holdout_selection",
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
