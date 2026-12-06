//! Native Linear portfolio jobs, using immutable experiment input evidence.
use super::{
    cursor, experiment_sources, multivariate, pair_sources::PinnedPortEvidence, pinned_dataset,
    result, *,
};
use okx_research::{
    economics::{LinearContract, QuoteAmount, SpotPair},
    portfolio_replay::{
        LinearMarginAssumption, MAX_PORTFOLIO_BARS,
        linear::{
            LINEAR_REPLAY_VERSION, LinearLeg, LinearReplay, LinearReplayRow, LinearTarget,
            MIXED_REPLAY_VERSION, MixedReplay, MixedReplayRow, MixedTarget, SpotLeg, replay_linear,
            replay_mixed,
        },
    },
};
use okx_strategy_core::query_plan::CompositionRevisions;
use okx_strategy_core::{
    event_study::{CheckedCausalCondition, EventCondition},
    query_plan::MAX_COMPOSITION_WORK_UNITS,
    time_series::ClosedRange,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

const SCHEMA: &str = "okx.research.linear-result/v1";
const INVALID: &str = "LINEAR_RESULT_MANIFEST_INVALID";
pub(super) const PAGE_CAPACITY: usize = 100;

pub(super) fn capabilities() -> Value {
    json!({
        "action":"linear_backtest","mcp_tool":"research.linear_backtest",
        "version":LINEAR_STUDY_VERSION,"result_schema":SCHEMA,
        "product":"linear_swap","max_legs":MAX_MULTIVARIATE_PORTS,"max_bars":MAX_BASKET_BARS,
        "source":"sha256_experiment_inputs_with_reference_and_funding_capture",
        "allocation":"native_causal_signed_contracts","data_mode":"counterfactual",
        "validation":"fixed_chronological_train_holdout_fresh_capital",
        "funding_valuation":"candle_close_proxy","venue_margin_verified":false,
        "historical_reference_verified":false,"historical_publication_verified":false,
        "result_views":["summary","export"],"trading_authority":false
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Source {
    instrument: String,
    experiment_artifact: ArtifactId,
    dataset_artifact: ArtifactId,
    reference_capture_artifact: ArtifactId,
    funding_capture_artifact: ArtifactId,
}

pub(super) struct Loaded {
    pub(super) evidence: Source,
    pub(super) contract: LinearContract,
    pub(super) bars: Option<Vec<replay::Bar>>,
    pub(super) observed: Vec<Option<f64>>,
}

pub(super) fn checked_conditions(
    study: &LinearStudySpec,
) -> Result<Vec<CheckedCausalCondition>, String> {
    let count = study.validate()?;
    let range = ClosedRange::strict(study.start_ms, study.end_ms, study.timeframe_ms)
        .map_err(str::to_owned)?;
    let mut work = count * study.legs.len() as u64 * 32;
    study
        .legs
        .iter()
        .map(|leg| {
            let checked = CheckedCausalCondition::compile(&leg.graph, range)?;
            work = work
                .checked_add(checked.estimated_work_units())
                .filter(|&value| value <= MAX_COMPOSITION_WORK_UNITS)
                .ok_or("LINEAR_COMBINED_WORK_LIMIT")?;
            let lot = decimal(&leg.contract_lot)?;
            for target in [&leg.on_true_contracts, &leg.on_false_contracts] {
                if decimal(target)?.checked_rem(lot) != Some(Decimal::ZERO) {
                    return Err("LINEAR_TARGET_LOT_INVALID".into());
                }
            }
            Ok(checked)
        })
        .collect()
}

pub(super) fn decimal(value: &str) -> Result<Decimal, String> {
    Decimal::from_str(value).map_err(|_| "LINEAR_DECIMAL_INVALID".into())
}

pub(super) fn load(
    store: &ResearchArtifactStore,
    study: &LinearStudySpec,
    leg: &LinearStudyLeg,
    collect: bool,
) -> Result<Loaded, String> {
    let experiment_artifact =
        ArtifactId::try_from(leg.experiment_artifact.clone()).map_err(|error| error.to_string())?;
    let inputs: ExperimentInputs = result::read_bounded_evidence(store, &experiment_artifact)?;
    if inputs.instrument != leg.instrument
        || inputs.economic_basis.quote_currency() != study.capital.currency
        || inputs.timeframe_ms != study.timeframe_ms
        || inputs.requested_range.start_ms != study.start_ms
        || inputs.requested_range.end_ms != study.end_ms
        || inputs.effective_range.start_ms != study.start_ms
        || inputs.effective_range.end_ms != study.end_ms
        || inputs.bar_count != study.validate()? as usize
        || inputs.bar_count > MAX_PORTFOLIO_BARS
    {
        return Err("LINEAR_SOURCE_GRID_OR_CURRENCY_MISMATCH".into());
    }
    let captures = experiment_sources::verify_experiment_captures(store, &inputs)?;
    let contract = inputs.economic_basis.linear_contract()?;
    let reference_capture_artifact = inputs
        .economic_basis
        .reference_capture_id()
        .cloned()
        .ok_or("LINEAR_REFERENCE_CAPTURE_REQUIRED")?;
    let (funding, _) = inputs
        .economic_basis
        .funding_evidence()?
        .ok_or("LINEAR_FUNDING_CAPTURE_REQUIRED")?;
    let observed = captures
        .observed_rates
        .ok_or("LINEAR_FUNDING_CAPTURE_REQUIRED")?;
    let (_, bars, _) = experiment_sources::verify_experiment_dataset(
        store,
        &inputs,
        None,
        Some(&observed),
        collect,
    )?;
    Ok(Loaded {
        evidence: Source {
            instrument: leg.instrument.clone(),
            experiment_artifact,
            dataset_artifact: inputs.dataset_artifact.clone(),
            reference_capture_artifact,
            funding_capture_artifact: funding.clone(),
        },
        contract,
        bars,
        observed,
    })
}

pub(super) fn preflight(
    store: &ResearchArtifactStore,
    study: &LinearStudySpec,
) -> Result<(), String> {
    checked_conditions(study)?;
    for leg in &study.legs {
        load(store, study, leg, false)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PhaseSummary {
    start: usize,
    end: usize,
    rows: usize,
    initial_cash: Decimal,
    final_equity: Decimal,
    gross_pnl: Decimal,
    slippage_cost: Decimal,
    fees: Decimal,
    funding_paid: Decimal,
    stopped_at_open: Option<u64>,
    stopped_at_close: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Row {
    Phase {
        phase: usize,
        summary: PhaseSummary,
    },
    Target {
        closed_ms: u64,
        target: LinearTarget,
    },
    Equity {
        phase: usize,
        value: LinearReplayRow,
    },
}

fn evaluate(
    store: &ResearchArtifactStore,
    study: &LinearStudySpec,
    cancel: impl Fn() -> bool,
) -> Result<(Vec<Source>, Vec<Row>), String> {
    let count = study.validate()? as usize;
    let conditions = checked_conditions(study)?;
    let mut loaded = Vec::new();
    let mut signals = Vec::new();
    for (spec, condition) in study.legs.iter().zip(conditions) {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let source = load(store, study, spec, true)?;
        let bars = source
            .bars
            .as_deref()
            .ok_or("LINEAR_SOURCE_BARS_REQUIRED")?;
        let closed = portfolio_backtest::checked_closed_bars(bars)?;
        signals.push(condition.evaluate(&closed, &cancel)?);
        loaded.push(source);
    }
    let quantities = study
        .legs
        .iter()
        .map(|leg| {
            Ok((
                decimal(&leg.on_true_contracts)?,
                decimal(&leg.on_false_contracts)?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut targets = Vec::with_capacity(count);
    for index in 0..count {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let target = signals
            .iter()
            .zip(&quantities)
            .map(|(signal, &(yes, no))| match signal[index] {
                EventCondition::Triggered => Some(yes),
                EventCondition::NotTriggered => Some(no),
                EventCondition::Unknown => None,
            })
            .collect::<Option<Vec<_>>>();
        targets.push(target.map_or(LinearTarget::Unknown, LinearTarget::Contracts));
    }
    let legs = study
        .legs
        .iter()
        .zip(&loaded)
        .map(|(leg, source)| {
            Ok(LinearLeg {
                contract: &source.contract,
                bars: source
                    .bars
                    .as_deref()
                    .ok_or("LINEAR_SOURCE_BARS_REQUIRED")?,
                observed_funding: &source.observed,
                contract_lot: decimal(&leg.contract_lot)?,
                margin: LinearMarginAssumption {
                    initial_bps: leg.initial_margin_bps,
                    maintenance_bps: leg.maintenance_margin_bps,
                },
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let capital = QuoteAmount::exact(&study.capital.currency, decimal(&study.capital.amount)?)?;
    let split = ((study.train_end_closed_ms - study.start_ms) / study.timeframe_ms) as usize;
    let mut rows = Vec::new();
    let mut equity = Vec::new();
    for (phase, (start, end)) in [(1, split), (split, count)].into_iter().enumerate() {
        let LinearReplay {
            rows: points,
            initial_cash,
            final_equity,
            gross_pnl,
            slippage_cost,
            fees,
            funding_paid,
            stopped_at_open,
            stopped_at_close,
        } = replay_linear(
            &capital,
            &legs,
            &targets,
            study.costs.taker_fee_bps,
            study.costs.slippage_bps,
            study.timeframe_ms,
            start,
            end,
            &cancel,
        )?;
        rows.push(Row::Phase {
            phase,
            summary: PhaseSummary {
                start,
                end,
                rows: points.len(),
                initial_cash,
                final_equity,
                gross_pnl,
                slippage_cost,
                fees,
                funding_paid,
                stopped_at_open,
                stopped_at_close,
            },
        });
        equity.extend(points.into_iter().map(|value| Row::Equity { phase, value }));
    }
    for (index, target) in targets.into_iter().enumerate() {
        rows.push(Row::Target {
            closed_ms: study.start_ms + (index as u64 + 1) * study.timeframe_ms,
            target,
        });
    }
    rows.extend(equity);
    Ok((
        loaded.into_iter().map(|source| source.evidence).collect(),
        rows,
    ))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LinearRoot {
    kind: String,
    schema: String,
    code_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_revisions: Option<CompositionRevisions>,
    study: LinearStudySpec,
    sources: Vec<Source>,
    row_pages: Vec<ArtifactId>,
    total_rows: usize,
}

impl LinearRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        let count = self.study.validate()? as usize;
        checked_conditions(&self.study)?;
        if self.kind != "linear_backtest"
            || self.schema != SCHEMA
            || self.code_version != LINEAR_REPLAY_VERSION
            || self.sources.len() != self.study.legs.len()
            || !(2 + count..=1 + count * 2).contains(&self.total_rows)
            || self.row_pages.len() != self.total_rows.div_ceil(PAGE_CAPACITY)
        {
            return Err(INVALID.into());
        }
        for (source, leg) in self.sources.iter().zip(&self.study.legs) {
            if source.instrument != leg.instrument
                || source.experiment_artifact.as_str() != leg.experiment_artifact
            {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }
}

pub(super) fn publish_rows<T: Serialize>(
    store: &ResearchArtifactStore,
    rows: &[T],
    cancelled: impl Fn() -> bool,
) -> Result<Vec<ArtifactId>, String> {
    let mut row_pages = Vec::new();
    for page in rows.chunks(PAGE_CAPACITY) {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let (id, _) = store
            .publish_evidence(&page)
            .map_err(|error| error.to_string())?;
        row_pages.push(ArtifactId::try_from(id).map_err(|error| error.to_string())?);
    }
    Ok(row_pages)
}

pub(super) fn verify_replayed_rows<T: serde::de::DeserializeOwned + PartialEq>(
    store: &ResearchArtifactStore,
    pages: &[ArtifactId],
    replayed: &[T],
    error: &str,
) -> Result<(), String> {
    for (index, id) in pages.iter().enumerate() {
        let page: Vec<T> = result::read_bounded_evidence(store, id)?;
        let start = index * PAGE_CAPACITY;
        let end = (start + PAGE_CAPACITY).min(replayed.len());
        if page.as_slice() != &replayed[start..end] {
            return Err(error.into());
        }
    }
    Ok(())
}

impl AnalyticsService {
    pub(super) async fn execute_linear_backtest(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_linear_backtest()?;
        let ResearchRequest::LinearBacktest { study, .. } = request else {
            return Err("LINEAR_REQUEST_KIND_MISMATCH".into());
        };
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                let (sources, rows) = evaluate(&store, &study, cancelled)?;
                let row_pages = publish_rows(&store, &rows, cancelled)?;
                let root = LinearRoot {
                    kind: "linear_backtest".into(),
                    schema: SCHEMA.into(),
                    code_version: LINEAR_REPLAY_VERSION.into(),
                    operation_revisions: Some(CompositionRevisions::capture(
                        study.legs.iter().map(|leg| &leg.graph),
                    )),
                    study: *study,
                    sources,
                    row_pages,
                    total_rows: rows.len(),
                };
                root.validate()?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                Ok(store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())?
                    .0)
            })
            .await
    }
}

fn recipe(root: &LinearRoot) -> Vec<Value> {
    let mut rows = vec![json!({
        "kind":"recipe","version":root.study.version,"capital":root.study.capital,
        "costs":root.study.costs,"start_ms":root.study.start_ms,"end_ms":root.study.end_ms,
        "timeframe_ms":root.study.timeframe_ms,"train_end_closed_ms":root.study.train_end_closed_ms
    })];
    for (index, (leg, source)) in root.study.legs.iter().zip(&root.sources).enumerate() {
        rows.push(json!({
            "kind":"leg","index":index,"source":source,"contract_lot":leg.contract_lot,
            "on_true_contracts":leg.on_true_contracts,"on_false_contracts":leg.on_false_contracts,
            "initial_margin_bps":leg.initial_margin_bps,"maintenance_margin_bps":leg.maintenance_margin_bps,
            "graph_version":leg.graph.version,"result_steps":leg.graph.result_steps
        }));
        for (step_index, step) in leg.graph.steps.iter().enumerate() {
            rows.push(json!({"kind":"step","index":index,"step_index":step_index,"step":step}));
        }
    }
    rows
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    expires_at_ms: Option<u64>,
    root: &LinearRoot,
    cursor: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    let offset = cursor.map_or(0, |token| token.offset);
    if limit == 0 {
        return Err("INVALID_RESULT_LIMIT".into());
    }
    let mut header = json!({
        "schema":SCHEMA,"job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "capital":root.study.capital,"view":view,
        "model":"counterfactual_variation_cash_candle_close_funding_proxy",
        "historical_reference_verified":false,"historical_publication_verified":false,
        "venue_margin_verified":false,"venue_mark_verified":false,"trading_authority":false
    });
    let (rows, total) = match view {
        ResearchResultView::Summary => {
            let rows: Vec<Row> = result::read_page_window(
                store,
                &root.row_pages,
                root.total_rows,
                PAGE_CAPACITY,
                offset,
                limit,
                cursor.is_some(),
            )?;
            let rows = rows
                .into_iter()
                .map(|row| serde_json::to_value(row).map_err(|error| error.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            (rows, root.total_rows)
        }
        ResearchResultView::Export => {
            CompositionRevisions::require(
                root.operation_revisions.as_ref(),
                root.study.legs.iter().map(|leg| &leg.graph),
            )?;
            let steps = recipe(root);
            if offset >= steps.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            let (sources, replayed) = evaluate(store, &root.study, || false)?;
            if sources != root.sources || replayed.len() != root.total_rows {
                return Err("LINEAR_REEXECUTION_MISMATCH".into());
            }
            verify_replayed_rows(
                store,
                &root.row_pages,
                &replayed,
                "LINEAR_REEXECUTION_MISMATCH",
            )?;
            header["schema"] = json!("okx.research.linear-export/v1");
            header["operation_revisions"] = json!(root.operation_revisions);
            header["integrity"] = json!({
                "source_checksums_verified":true,"row_checksums_verified":true,
                "operation_revisions_verified":true,"semantic_reexecution_verified":true,"historical_publication_verified":false
            });
            let total = steps.len();
            (
                steps
                    .into_iter()
                    .skip(offset)
                    .take(limit as usize)
                    .collect(),
                total,
            )
        }
        _ => return Err("LINEAR_RESULT_VIEW_UNSUPPORTED".into()),
    };
    multivariate::bounded_page(
        header,
        rows,
        total,
        offset,
        job_id,
        root_id,
        leaf_id,
        view,
        signing_key,
    )
}

const MIXED_SCHEMA: &str = "okx.research.mixed-result/v1";
const MIXED_INVALID: &str = "MIXED_RESULT_MANIFEST_INVALID";

pub(super) fn mixed_capabilities() -> Value {
    json!({
        "action":"mixed_backtest","mcp_tool":"research.mixed_backtest","version":MIXED_STUDY_VERSION,"result_schema":MIXED_SCHEMA,
        "products":["spot","linear_swap"],"max_legs":MAX_MULTIVARIATE_PORTS,"max_bars":MAX_BASKET_BARS,
        "data_mode":"counterfactual","allocation":"native_causal_absolute_quantities",
        "validation":"fixed_chronological_train_holdout_fresh_capital",
        "spot_collateral":false,"funding_valuation":"candle_close_proxy",
        "venue_margin_verified":false,"historical_reference_verified":false,
        "historical_publication_verified":false,"result_views":["summary","export"],
        "trading_authority":false
    })
}

fn mixed_conditions(
    study: &MixedStudySpec,
) -> Result<(Vec<CheckedCausalCondition>, Vec<CheckedCausalCondition>), String> {
    let count = study.validate()?;
    let linear = checked_conditions(&study.linear)?;
    let range = ClosedRange::strict(
        study.linear.start_ms,
        study.linear.end_ms,
        study.linear.timeframe_ms,
    )
    .map_err(str::to_owned)?;
    let mut work = count * (study.linear.legs.len() + study.spot_legs.len()) as u64 * 32;
    for condition in &linear {
        work = work
            .checked_add(condition.estimated_work_units())
            .filter(|&value| value <= MAX_COMPOSITION_WORK_UNITS)
            .ok_or("MIXED_COMBINED_WORK_LIMIT")?;
    }
    let spot = study
        .spot_legs
        .iter()
        .map(|leg| {
            let checked = CheckedCausalCondition::compile(&leg.graph, range)?;
            work = work
                .checked_add(checked.estimated_work_units())
                .filter(|&value| value <= MAX_COMPOSITION_WORK_UNITS)
                .ok_or("MIXED_COMBINED_WORK_LIMIT")?;
            let lot = decimal(&leg.base_lot)?;
            for value in [&leg.on_true_base, &leg.on_false_base] {
                if decimal(value)?.checked_rem(lot) != Some(Decimal::ZERO) {
                    return Err("MIXED_SPOT_TARGET_LOT_INVALID".into());
                }
            }
            Ok(checked)
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((linear, spot))
}

pub(super) fn spot_expected(port: &JointPinnedPort) -> pinned_dataset::PinnedExpected<'_> {
    pinned_dataset::PinnedExpected {
        instrument: &port.instrument,
        timeframe_ms: port.timeframe_ms,
        start_ms: port.start_ms,
        end_ms: port.end_ms,
    }
}

pub(super) fn mixed_preflight(
    store: &ResearchArtifactStore,
    study: &MixedStudySpec,
) -> Result<(), String> {
    mixed_conditions(study)?;
    for leg in &study.linear.legs {
        load(store, &study.linear, leg, false)?;
    }
    for leg in &study.spot_legs {
        let port = &leg.dataset;
        let metadata = pinned_dataset::verify_pinned_graph_dataset(
            store,
            &port.artifact_id,
            &spot_expected(port),
            MAX_PORTFOLIO_BARS,
        )?;
        if metadata.economic_basis.quote_currency() != study.linear.capital.currency
            || metadata.bar_count as u64 != study.validate()?
        {
            return Err("MIXED_SPOT_SOURCE_MISMATCH".into());
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MixedSources {
    linear: Vec<Source>,
    spot: Vec<PinnedPortEvidence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum MixedRow {
    Phase { phase: usize, summary: PhaseSummary },
    Target { closed_ms: u64, target: MixedTarget },
    Equity { phase: usize, value: MixedReplayRow },
}

fn evaluate_mixed(
    store: &ResearchArtifactStore,
    study: &MixedStudySpec,
    cancel: impl Fn() -> bool,
) -> Result<(MixedSources, Vec<MixedRow>), String> {
    let count = study.validate()? as usize;
    let (linear_conditions, spot_conditions) = mixed_conditions(study)?;
    let mut loaded = Vec::new();
    let mut linear_signals = Vec::new();
    for (spec, condition) in study.linear.legs.iter().zip(linear_conditions) {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let source = load(store, &study.linear, spec, true)?;
        let bars = source
            .bars
            .as_deref()
            .ok_or("LINEAR_SOURCE_BARS_REQUIRED")?;
        let closed = portfolio_backtest::checked_closed_bars(bars)?;
        linear_signals.push(condition.evaluate(&closed, &cancel)?);
        loaded.push(source);
    }
    let mut spot_datasets = Vec::new();
    let mut spot_signals = Vec::new();
    let mut spot_pairs = Vec::new();
    let mut spot_evidence = Vec::new();
    for (leg, condition) in study.spot_legs.iter().zip(spot_conditions) {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let port = &leg.dataset;
        let dataset = pinned_dataset::load_pinned_graph_dataset(
            store,
            &port.artifact_id,
            &spot_expected(port),
            MAX_PORTFOLIO_BARS,
        )?;
        if dataset.bars.len() != count
            || dataset.metadata.economic_basis.quote_currency() != study.linear.capital.currency
        {
            return Err("MIXED_SPOT_SOURCE_MISMATCH".into());
        }
        let closed = portfolio_backtest::checked_closed_bars(&dataset.bars)?;
        spot_signals.push(condition.evaluate(&closed, &cancel)?);
        spot_evidence.push(PinnedPortEvidence::new(port, &dataset)?);
        spot_pairs.push(SpotPair::from_instrument(&port.instrument)?);
        spot_datasets.push(dataset);
    }
    let linear_values = study
        .linear
        .legs
        .iter()
        .map(|leg| {
            Ok((
                decimal(&leg.on_true_contracts)?,
                decimal(&leg.on_false_contracts)?,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let spot_values = study
        .spot_legs
        .iter()
        .map(|leg| Ok((decimal(&leg.on_true_base)?, decimal(&leg.on_false_base)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let target_at =
        |signals: &[Vec<EventCondition>], values: &[(Decimal, Decimal)], index: usize| {
            signals
                .iter()
                .zip(values)
                .map(|(signal, &(yes, no))| match signal[index] {
                    EventCondition::Triggered => Some(yes),
                    EventCondition::NotTriggered => Some(no),
                    EventCondition::Unknown => None,
                })
                .collect::<Option<Vec<_>>>()
        };
    let mut targets = Vec::with_capacity(count);
    for index in 0..count {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let target = match (
            target_at(&spot_signals, &spot_values, index),
            target_at(&linear_signals, &linear_values, index),
        ) {
            (Some(spot_base), Some(signed_contracts)) => MixedTarget::Positions {
                spot_base,
                signed_contracts,
            },
            _ => MixedTarget::Unknown,
        };
        targets.push(target);
    }
    let linear = study
        .linear
        .legs
        .iter()
        .zip(&loaded)
        .map(|(leg, source)| {
            Ok(LinearLeg {
                contract: &source.contract,
                bars: source
                    .bars
                    .as_deref()
                    .ok_or("LINEAR_SOURCE_BARS_REQUIRED")?,
                observed_funding: &source.observed,
                contract_lot: decimal(&leg.contract_lot)?,
                margin: LinearMarginAssumption {
                    initial_bps: leg.initial_margin_bps,
                    maintenance_bps: leg.maintenance_margin_bps,
                },
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let spot = study
        .spot_legs
        .iter()
        .zip(&spot_pairs)
        .zip(&spot_datasets)
        .map(|((leg, pair), dataset)| {
            Ok(SpotLeg {
                pair,
                bars: &dataset.bars,
                base_lot: decimal(&leg.base_lot)?,
                min_notional: decimal(&leg.min_notional_quote)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let recipe = &study.linear;
    let capital = QuoteAmount::exact(&recipe.capital.currency, decimal(&recipe.capital.amount)?)?;
    let split = ((recipe.train_end_closed_ms - recipe.start_ms) / recipe.timeframe_ms) as usize;
    let mut rows = Vec::new();
    let mut equity = Vec::new();
    for (phase, (start, end)) in [(1, split), (split, count)].into_iter().enumerate() {
        let MixedReplay {
            rows: points,
            initial_cash,
            final_equity,
            gross_pnl,
            slippage_cost,
            fees,
            funding_paid,
            stopped_at_open,
            stopped_at_close,
        } = replay_mixed(
            &capital,
            &spot,
            &linear,
            &targets,
            recipe.costs.taker_fee_bps,
            recipe.costs.slippage_bps,
            recipe.timeframe_ms,
            start,
            end,
            &cancel,
        )?;
        rows.push(MixedRow::Phase {
            phase,
            summary: PhaseSummary {
                start,
                end,
                rows: points.len(),
                initial_cash,
                final_equity,
                gross_pnl,
                slippage_cost,
                fees,
                funding_paid,
                stopped_at_open,
                stopped_at_close,
            },
        });
        equity.extend(
            points
                .into_iter()
                .map(|value| MixedRow::Equity { phase, value }),
        );
    }
    for (index, target) in targets.into_iter().enumerate() {
        rows.push(MixedRow::Target {
            closed_ms: recipe.start_ms + (index as u64 + 1) * recipe.timeframe_ms,
            target,
        });
    }
    rows.extend(equity);
    Ok((
        MixedSources {
            linear: loaded.into_iter().map(|source| source.evidence).collect(),
            spot: spot_evidence,
        },
        rows,
    ))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MixedRoot {
    kind: String,
    schema: String,
    code_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_revisions: Option<CompositionRevisions>,
    study: MixedStudySpec,
    sources: MixedSources,
    row_pages: Vec<ArtifactId>,
    total_rows: usize,
}

fn mixed_graphs(
    study: &MixedStudySpec,
) -> impl Iterator<Item = &okx_strategy_core::query_plan::CompositionRequest> {
    study
        .linear
        .legs
        .iter()
        .map(|leg| &leg.graph)
        .chain(study.spot_legs.iter().map(|leg| &leg.graph))
}

impl MixedRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        let count = self.study.validate()? as usize;
        mixed_conditions(&self.study)?;
        if self.kind != "mixed_backtest"
            || self.schema != MIXED_SCHEMA
            || self.code_version != MIXED_REPLAY_VERSION
            || self.sources.linear.len() != self.study.linear.legs.len()
            || self.sources.spot.len() != self.study.spot_legs.len()
            || !(2 + count..=1 + count * 2).contains(&self.total_rows)
            || self.row_pages.len() != self.total_rows.div_ceil(PAGE_CAPACITY)
        {
            return Err(MIXED_INVALID.into());
        }
        for (source, leg) in self.sources.linear.iter().zip(&self.study.linear.legs) {
            if source.instrument != leg.instrument
                || source.experiment_artifact.as_str() != leg.experiment_artifact
            {
                return Err(MIXED_INVALID.into());
            }
        }
        for (source, leg) in self.sources.spot.iter().zip(&self.study.spot_legs) {
            let port = &leg.dataset;
            if source.instrument != port.instrument
                || source.dataset_artifact.as_str() != port.artifact_id
                || (source.start_ms, source.end_ms, source.timeframe_ms)
                    != (port.start_ms, port.end_ms, port.timeframe_ms)
                || source.economic_basis.quote_currency() != self.study.linear.capital.currency
            {
                return Err(MIXED_INVALID.into());
            }
        }
        Ok(())
    }
}

impl AnalyticsService {
    pub(super) async fn execute_mixed_backtest(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_mixed_backtest()?;
        let ResearchRequest::MixedBacktest { study, .. } = request else {
            return Err("MIXED_REQUEST_KIND_MISMATCH".into());
        };
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                let (sources, rows) = evaluate_mixed(&store, &study, cancelled)?;
                let row_pages = publish_rows(&store, &rows, cancelled)?;
                let root = MixedRoot {
                    kind: "mixed_backtest".into(),
                    schema: MIXED_SCHEMA.into(),
                    code_version: MIXED_REPLAY_VERSION.into(),
                    operation_revisions: Some(CompositionRevisions::capture(mixed_graphs(&study))),
                    study: *study,
                    sources,
                    row_pages,
                    total_rows: rows.len(),
                };
                root.validate()?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                Ok(store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())?
                    .0)
            })
            .await
    }
}

fn mixed_recipe(root: &MixedRoot) -> Vec<Value> {
    let linear = &root.study.linear;
    let mut rows = vec![json!({
        "kind":"recipe","version":root.study.version,"linear_version":linear.version,
        "capital":linear.capital,"costs":linear.costs,"start_ms":linear.start_ms,
        "end_ms":linear.end_ms,"timeframe_ms":linear.timeframe_ms,
        "train_end_closed_ms":linear.train_end_closed_ms
    })];
    for (index, (leg, source)) in linear.legs.iter().zip(&root.sources.linear).enumerate() {
        rows.push(json!({
            "kind":"leg","product":"linear_swap","index":index,"source":source,
            "contract_lot":leg.contract_lot,"on_true_contracts":leg.on_true_contracts,
            "on_false_contracts":leg.on_false_contracts,"initial_margin_bps":leg.initial_margin_bps,
            "maintenance_margin_bps":leg.maintenance_margin_bps,
            "graph_version":leg.graph.version,"result_steps":leg.graph.result_steps
        }));
        for (step_index, step) in leg.graph.steps.iter().enumerate() {
            rows.push(json!({"kind":"step","product":"linear_swap","index":index,"step_index":step_index,"step":step}));
        }
    }
    for (index, (leg, source)) in root
        .study
        .spot_legs
        .iter()
        .zip(&root.sources.spot)
        .enumerate()
    {
        rows.push(json!({
            "kind":"leg","product":"spot","index":index,"source":source,
            "base_lot":leg.base_lot,"min_notional_quote":leg.min_notional_quote,
            "on_true_base":leg.on_true_base,"on_false_base":leg.on_false_base,
            "graph_version":leg.graph.version,"result_steps":leg.graph.result_steps
        }));
        for (step_index, step) in leg.graph.steps.iter().enumerate() {
            rows.push(json!({"kind":"step","product":"spot","index":index,"step_index":step_index,"step":step}));
        }
    }
    rows
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project_mixed(
    store: &ResearchArtifactStore,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    expires_at_ms: Option<u64>,
    root: &MixedRoot,
    cursor: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    let offset = cursor.map_or(0, |token| token.offset);
    if limit == 0 {
        return Err("INVALID_RESULT_LIMIT".into());
    }
    let mut header = json!({
        "schema":MIXED_SCHEMA,"job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "capital":root.study.linear.capital,"view":view,
        "model":"counterfactual_cash_backed_spot_and_linear_variation_cash",
        "funding_valuation":"candle_close_proxy","spot_collateral":false,
        "historical_reference_verified":false,"historical_publication_verified":false,
        "venue_margin_verified":false,"venue_mark_verified":false,"trading_authority":false
    });
    let (rows, total) = match view {
        ResearchResultView::Summary => {
            let rows: Vec<MixedRow> = result::read_page_window(
                store,
                &root.row_pages,
                root.total_rows,
                PAGE_CAPACITY,
                offset,
                limit,
                cursor.is_some(),
            )?;
            let rows = rows
                .into_iter()
                .map(|row| serde_json::to_value(row).map_err(|error| error.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            (rows, root.total_rows)
        }
        ResearchResultView::Export => {
            CompositionRevisions::require(
                root.operation_revisions.as_ref(),
                mixed_graphs(&root.study),
            )?;
            let steps = mixed_recipe(root);
            if offset >= steps.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            let (sources, replayed) = evaluate_mixed(store, &root.study, || false)?;
            if sources != root.sources || replayed.len() != root.total_rows {
                return Err("MIXED_REEXECUTION_MISMATCH".into());
            }
            verify_replayed_rows(
                store,
                &root.row_pages,
                &replayed,
                "MIXED_REEXECUTION_MISMATCH",
            )?;
            header["schema"] = json!("okx.research.mixed-export/v1");
            header["operation_revisions"] = json!(root.operation_revisions);
            header["integrity"] = json!({
                "source_checksums_verified":true,"row_checksums_verified":true,
                "operation_revisions_verified":true,"semantic_reexecution_verified":true,"historical_publication_verified":false
            });
            let total = steps.len();
            (
                steps
                    .into_iter()
                    .skip(offset)
                    .take(limit as usize)
                    .collect(),
                total,
            )
        }
        _ => return Err("MIXED_RESULT_VIEW_UNSUPPORTED".into()),
    };
    multivariate::bounded_page(
        header,
        rows,
        total,
        offset,
        job_id,
        root_id,
        leaf_id,
        view,
        signing_key,
    )
}
