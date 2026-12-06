//! Dated and continuous legs on the existing Research cash ledger.
use super::{dated_sources, linear_backtest as shared, pair_sources::PinnedPortEvidence, *};
use okx_research::{
    economics::{QuoteAmount, SpotPair},
    portfolio_replay::{
        LinearMarginAssumption, MAX_PORTFOLIO_BARS,
        linear::{
            DATED_REPLAY_VERSION, DatedDelivery, DatedLeg, ExpiryReceipt, LinearLeg,
            MixedReplayRow, MixedTarget, SpotLeg, replay_dated,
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
use shared::{PAGE_CAPACITY, decimal};

const SCHEMA: &str = "okx.research.dated-result/v1";
const INVALID: &str = "DATED_RESULT_INVALID";

pub(super) fn capabilities() -> Value {
    json!({
        "action":"dated_backtest","mcp_tool":"research.dated_backtest","version":DATED_STUDY_VERSION,
        "result_schema":SCHEMA,"products":["linear_futures","linear_swap","spot"],
        "max_legs":MAX_MULTIVARIATE_PORTS,"max_bars":MAX_BASKET_BARS,
        "data_mode":"counterfactual","validation":"chronological_fresh_capital",
        "settlement":"explicit_retrospective_delivery_not_causal_signal",
        "historical_publication_verified":false,"venue_margin_verified":false,
        "trading_authority":false,"result_views":["summary","export"]
    })
}

struct Conditions {
    dated: Vec<CheckedCausalCondition>,
    swaps: Vec<CheckedCausalCondition>,
    spot: Vec<CheckedCausalCondition>,
}

fn conditions(study: &DatedStudySpec) -> Result<Conditions, String> {
    let count = study.validate()?;
    let legs = study.dated_legs.len() + study.swap_legs.len() + study.spot_legs.len();
    let mut work = count * legs as u64 * 32;
    let swaps = if study.swap_legs.is_empty() {
        Vec::new()
    } else {
        shared::checked_conditions(&study.swap_recipe())?
    };
    for condition in &swaps {
        work = work
            .checked_add(condition.estimated_work_units())
            .filter(|value| *value <= MAX_COMPOSITION_WORK_UNITS)
            .ok_or("DATED_COMBINED_WORK_LIMIT")?;
    }
    let mut compile = |graph, start, end| {
        let range = ClosedRange::strict(start, end, study.timeframe_ms).map_err(str::to_owned)?;
        let condition = CheckedCausalCondition::compile(graph, range)?;
        work = work
            .checked_add(condition.estimated_work_units())
            .filter(|value| *value <= MAX_COMPOSITION_WORK_UNITS)
            .ok_or("DATED_COMBINED_WORK_LIMIT")?;
        Ok::<_, String>(condition)
    };
    let mut dated = Vec::new();
    for leg in &study.dated_legs {
        dated.push(compile(&leg.graph, leg.start_ms, leg.end_ms)?);
    }
    let mut spot = Vec::new();
    for leg in &study.spot_legs {
        spot.push(compile(&leg.graph, study.start_ms, study.end_ms)?);
        let lot = decimal(&leg.base_lot)?;
        for target in [&leg.on_true_base, &leg.on_false_base] {
            if decimal(target)?.checked_rem(lot) != Some(Decimal::ZERO) {
                return Err("DATED_SPOT_LOT_INVALID".into());
            }
        }
    }
    Ok(Conditions { dated, swaps, spot })
}

fn load_dated(
    store: &ResearchArtifactStore,
    study: &DatedStudySpec,
    leg: &DatedStudyLeg,
    collect: bool,
) -> Result<dated_sources::VerifiedDatedDataset, String> {
    let id =
        ArtifactId::try_from(leg.dataset_artifact.as_str()).map_err(|error| error.to_string())?;
    let source = dated_sources::verify(store, &id, collect)?;
    let window = source.manifest.window();
    let contract = &source.contract;
    let listed = contract.listed_ms().max(study.start_ms);
    let first = listed
        .div_ceil(study.timeframe_ms)
        .checked_mul(study.timeframe_ms)
        .ok_or("DATED_SOURCE_GRID_INVALID")?;
    if contract.instrument() != leg.instrument
        || contract.quote_currency() != study.capital.currency
        || window.start_ms != leg.start_ms
        || window.end_ms != leg.end_ms
        || window.timeframe_ms != study.timeframe_ms
        || first != leg.start_ms
        || study.end_ms.min(contract.expiry_ms()) != leg.end_ms
    {
        return Err("DATED_SOURCE_GRID_OR_CURRENCY_MISMATCH".into());
    }
    for target in [&leg.on_true_contracts, &leg.on_false_contracts] {
        contract.validate_quantity(decimal(target)?)?;
    }
    Ok(source)
}

pub(super) fn preflight(
    store: &ResearchArtifactStore,
    study: &DatedStudySpec,
) -> Result<(), String> {
    conditions(study)?;
    for leg in &study.dated_legs {
        load_dated(store, study, leg, false)?;
    }
    let swaps = study.swap_recipe();
    for leg in &study.swap_legs {
        shared::load(store, &swaps, leg, false)?;
    }
    for leg in &study.spot_legs {
        pinned_dataset::verify_pinned_graph_dataset(
            store,
            &leg.dataset.artifact_id,
            &shared::spot_expected(&leg.dataset),
            MAX_PORTFOLIO_BARS,
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    dated: Vec<dated_sources::DatedDataset>,
    swaps: Vec<shared::Source>,
    spot: Vec<PinnedPortEvidence>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Row {
    Phase { phase: usize, summary: PhaseSummary },
    Target { closed_ms: u64, target: MixedTarget },
    Equity { phase: usize, value: MixedReplayRow },
    Expiry { phase: usize, value: ExpiryReceipt },
}

fn targets_for(
    condition: CheckedCausalCondition,
    bars: &[replay::Bar],
    yes: &str,
    no: &str,
    cancel: &impl Fn() -> bool,
) -> Result<Vec<Option<Decimal>>, String> {
    let yes = decimal(yes)?;
    let no = decimal(no)?;
    Ok(condition
        .evaluate(&portfolio_backtest::checked_closed_bars(bars)?, cancel)?
        .into_iter()
        .map(|signal| match signal {
            EventCondition::Triggered => Some(yes),
            EventCondition::NotTriggered => Some(no),
            EventCondition::Unknown => None,
        })
        .collect())
}

fn evaluate(
    store: &ResearchArtifactStore,
    study: &DatedStudySpec,
    cancel: impl Fn() -> bool,
) -> Result<(Evidence, Vec<Row>), String> {
    let count = study.validate()? as usize;
    let checked = conditions(study)?;
    let mut dated = Vec::new();
    let mut dated_targets = Vec::new();
    for (leg, condition) in study.dated_legs.iter().zip(checked.dated) {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let source = load_dated(store, study, leg, true)?;
        let bars = source.bars.as_deref().ok_or("DATED_SOURCE_BARS_REQUIRED")?;
        let native = targets_for(
            condition,
            bars,
            &leg.on_true_contracts,
            &leg.on_false_contracts,
            &cancel,
        )?;
        // A decision at the final close cannot re-open an expired contract.
        // Before listing and after expiry the target is exactly zero; no
        // fabricated bars or causal forward-fill of another instrument.
        let mut targets = vec![Some(Decimal::ZERO); count];
        let offset = ((leg.start_ms - study.start_ms) / study.timeframe_ms) as usize;
        for (index, value) in native.into_iter().enumerate() {
            let closed = leg.start_ms + (index as u64 + 1) * study.timeframe_ms;
            if closed < source.contract.expiry_ms() {
                targets[offset + index] = value;
            }
        }
        dated_targets.push(targets);
        dated.push(source);
    }
    let mut swaps = Vec::new();
    let mut swap_targets = Vec::new();
    let swap_recipe = study.swap_recipe();
    for (leg, condition) in study.swap_legs.iter().zip(checked.swaps) {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let source = shared::load(store, &swap_recipe, leg, true)?;
        let bars = source
            .bars
            .as_deref()
            .ok_or("LINEAR_SOURCE_BARS_REQUIRED")?;
        swap_targets.push(targets_for(
            condition,
            bars,
            &leg.on_true_contracts,
            &leg.on_false_contracts,
            &cancel,
        )?);
        swaps.push(source);
    }
    let mut spot = Vec::new();
    let mut spot_pairs = Vec::new();
    let mut spot_targets = Vec::new();
    let mut spot_evidence = Vec::new();
    for (leg, condition) in study.spot_legs.iter().zip(checked.spot) {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let dataset = pinned_dataset::load_pinned_graph_dataset(
            store,
            &leg.dataset.artifact_id,
            &shared::spot_expected(&leg.dataset),
            MAX_PORTFOLIO_BARS,
        )?;
        spot_targets.push(targets_for(
            condition,
            &dataset.bars,
            &leg.on_true_base,
            &leg.on_false_base,
            &cancel,
        )?);
        spot_evidence.push(PinnedPortEvidence::new(&leg.dataset, &dataset)?);
        spot_pairs.push(SpotPair::from_instrument(&leg.dataset.instrument)?);
        spot.push(dataset);
    }
    let mut targets = Vec::with_capacity(count);
    for index in 0..count {
        if cancel() {
            return Err("CANCELLED".into());
        }
        let signed = swap_targets
            .iter()
            .chain(&dated_targets)
            .map(|values| values[index])
            .collect::<Option<Vec<_>>>();
        let base = spot_targets
            .iter()
            .map(|values| values[index])
            .collect::<Option<Vec<_>>>();
        targets.push(match (signed, base) {
            (Some(signed_contracts), Some(spot_base)) => MixedTarget::Positions {
                spot_base,
                signed_contracts,
            },
            _ => MixedTarget::Unknown,
        });
    }
    let dated_legs = study
        .dated_legs
        .iter()
        .zip(&dated)
        .map(|(leg, source)| {
            Ok(DatedLeg {
                contract: &source.contract,
                bars: source.bars.as_deref().ok_or("DATED_SOURCE_BARS_REQUIRED")?,
                margin: LinearMarginAssumption {
                    initial_bps: leg.initial_margin_bps,
                    maintenance_bps: leg.maintenance_margin_bps,
                },
                delivery: source.settlement.as_ref().map(|observation| DatedDelivery {
                    observation,
                    settlement_fee_bps: leg.settlement_fee_bps,
                }),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let swap_legs = study
        .swap_legs
        .iter()
        .zip(&swaps)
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
    let spot_legs = study
        .spot_legs
        .iter()
        .zip(&spot_pairs)
        .zip(&spot)
        .map(|((leg, pair), dataset)| {
            Ok(SpotLeg {
                pair,
                bars: &dataset.bars,
                base_lot: decimal(&leg.base_lot)?,
                min_notional: decimal(&leg.min_notional_quote)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let capital = QuoteAmount::exact(&study.capital.currency, decimal(&study.capital.amount)?)?;
    let split = ((study.train_end_closed_ms - study.start_ms) / study.timeframe_ms) as usize;
    let mut rows = Vec::new();
    let mut details = Vec::new();
    for (phase, (start, end)) in [(1, split), (split, count)].into_iter().enumerate() {
        let replayed = replay_dated(
            &capital,
            &spot_legs,
            &swap_legs,
            &dated_legs,
            &targets,
            study.costs.taker_fee_bps,
            study.costs.slippage_bps,
            study.timeframe_ms,
            start,
            end,
            &cancel,
        )?;
        let p = replayed.portfolio;
        rows.push(Row::Phase {
            phase,
            summary: PhaseSummary {
                start,
                end,
                rows: p.rows.len(),
                initial_cash: p.initial_cash,
                final_equity: p.final_equity,
                gross_pnl: p.gross_pnl,
                slippage_cost: p.slippage_cost,
                fees: p.fees,
                funding_paid: p.funding_paid,
                stopped_at_open: p.stopped_at_open,
                stopped_at_close: p.stopped_at_close,
            },
        });
        details.extend(p.rows.into_iter().map(|value| Row::Equity { phase, value }));
        details.extend(
            replayed
                .expiries
                .into_iter()
                .map(|value| Row::Expiry { phase, value }),
        );
    }
    rows.extend(
        targets
            .into_iter()
            .enumerate()
            .map(|(index, target)| Row::Target {
                closed_ms: study.start_ms + (index as u64 + 1) * study.timeframe_ms,
                target,
            }),
    );
    rows.extend(details);
    Ok((
        Evidence {
            dated: dated.into_iter().map(|source| source.manifest).collect(),
            swaps: swaps.into_iter().map(|source| source.evidence).collect(),
            spot: spot_evidence,
        },
        rows,
    ))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DatedRoot {
    kind: String,
    schema: String,
    code_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_revisions: Option<CompositionRevisions>,
    study: DatedStudySpec,
    sources: Evidence,
    row_pages: Vec<ArtifactId>,
    total_rows: usize,
}

fn study_graphs(
    study: &DatedStudySpec,
) -> impl Iterator<Item = &okx_strategy_core::query_plan::CompositionRequest> {
    study
        .dated_legs
        .iter()
        .map(|leg| &leg.graph)
        .chain(study.swap_legs.iter().map(|leg| &leg.graph))
        .chain(study.spot_legs.iter().map(|leg| &leg.graph))
}

impl DatedRoot {
    pub(super) fn source_ids(&self) -> impl Iterator<Item = &str> {
        self.study
            .dated_legs
            .iter()
            .map(|leg| leg.dataset_artifact.as_str())
            .chain(
                self.study
                    .swap_legs
                    .iter()
                    .map(|leg| leg.experiment_artifact.as_str()),
            )
            .chain(
                self.study
                    .spot_legs
                    .iter()
                    .map(|leg| leg.dataset.artifact_id.as_str()),
            )
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let count = self.study.validate()? as usize;
        conditions(&self.study)?;
        if self.kind != "dated_backtest"
            || self.schema != SCHEMA
            || self.code_version != DATED_REPLAY_VERSION
            || self.sources.dated.len() != self.study.dated_legs.len()
            || self.sources.swaps.len() != self.study.swap_legs.len()
            || self.sources.spot.len() != self.study.spot_legs.len()
            || !(count + 2..=2 * count + 1 + self.study.dated_legs.len()).contains(&self.total_rows)
            || self.row_pages.len() != self.total_rows.div_ceil(PAGE_CAPACITY)
        {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

impl AnalyticsService {
    pub(super) async fn execute_dated_backtest(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_dated_backtest()?;
        let ResearchRequest::DatedBacktest { study, .. } = request else {
            return Err("INVALID_DATED_BACKTEST_REQUEST".into());
        };
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |token| {
                let cancelled = || token.load(Ordering::Acquire);
                let (sources, rows) = evaluate(&store, &study, cancelled)?;
                let row_pages = shared::publish_rows(&store, &rows, cancelled)?;
                let root = DatedRoot {
                    kind: "dated_backtest".into(),
                    schema: SCHEMA.into(),
                    code_version: DATED_REPLAY_VERSION.into(),
                    operation_revisions: Some(CompositionRevisions::capture(study_graphs(&study))),
                    study: *study,
                    sources,
                    row_pages,
                    total_rows: rows.len(),
                };
                root.validate()?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                store
                    .publish_evidence(&root)
                    .map(|(id, _)| id)
                    .map_err(|error| error.to_string())
            })
            .await
    }
}

fn recipe(root: &DatedRoot) -> Vec<Value> {
    let s = &root.study;
    let mut rows = vec![
        json!({"kind":"recipe","version":s.version,"capital":s.capital,
        "start_ms":s.start_ms,"end_ms":s.end_ms,"timeframe_ms":s.timeframe_ms,
        "train_end_closed_ms":s.train_end_closed_ms,"costs":s.costs}),
    ];
    // Emit each graph step independently so export can use the existing
    // byte-bounded signed page even for the largest admitted graph.
    let groups = [
        (
            "linear_futures",
            s.dated_legs
                .iter()
                .map(|leg| serde_json::to_value(leg).unwrap_or(Value::Null))
                .collect::<Vec<_>>(),
        ),
        (
            "linear_swap",
            s.swap_legs
                .iter()
                .map(|leg| serde_json::to_value(leg).unwrap_or(Value::Null))
                .collect::<Vec<_>>(),
        ),
        (
            "spot",
            s.spot_legs
                .iter()
                .map(|leg| serde_json::to_value(leg).unwrap_or(Value::Null))
                .collect::<Vec<_>>(),
        ),
    ];
    for (product, legs) in groups {
        for (index, mut leg) in legs.into_iter().enumerate() {
            let graph = leg
                .get_mut("graph")
                .map(std::mem::take)
                .unwrap_or(Value::Null);
            if let Some(fields) = leg.as_object_mut() {
                fields.remove("graph");
            }
            rows.push(
                json!({"kind":"leg","product":product,"index":index,"spec":leg,
                "graph_version":graph["version"],"result_steps":graph["result_steps"]}),
            );
            if let Some(steps) = graph["steps"].as_array() {
                for (step_index, step) in steps.iter().enumerate() {
                    rows.push(json!({"kind":"step","product":product,"index":index,"step_index":step_index,"step":step}));
                }
            }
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
    root: &DatedRoot,
    cursor: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    let offset = cursor.map_or(0, |token| token.offset);
    if limit == 0 {
        return Err("INVALID_RESULT_LIMIT".into());
    }
    let mut header = json!({"schema":SCHEMA,"job_id":job_id,"result_id":root_id,
        "expires_at_ms":expires_at_ms,"capital":root.study.capital,"view":view,
        "model":"counterfactual_dated_and_continuous_shared_cash",
        "historical_publication_verified":false,"venue_margin_verified":false,"trading_authority":false});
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
            (
                rows.into_iter()
                    .map(|row| serde_json::to_value(row).map_err(|error| error.to_string()))
                    .collect::<Result<Vec<_>, _>>()?,
                root.total_rows,
            )
        }
        ResearchResultView::Export => {
            CompositionRevisions::require(
                root.operation_revisions.as_ref(),
                study_graphs(&root.study),
            )?;
            let (sources, replayed) = evaluate(store, &root.study, || false)?;
            if sources != root.sources || replayed.len() != root.total_rows {
                return Err("DATED_REEXECUTION_MISMATCH".into());
            }
            shared::verify_replayed_rows(
                store,
                &root.row_pages,
                &replayed,
                "DATED_REEXECUTION_MISMATCH",
            )?;
            let recipe = recipe(root);
            if offset >= recipe.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            header["schema"] = json!("okx.research.dated-export/v1");
            header["operation_revisions"] = json!(root.operation_revisions);
            header["integrity"] = json!({"source_checksums_verified":true,"row_checksums_verified":true,
                "operation_revisions_verified":true,"semantic_reexecution_verified":true,"historical_publication_verified":false});
            let total = recipe.len();
            (
                recipe
                    .into_iter()
                    .skip(offset)
                    .take(limit as usize)
                    .collect(),
                total,
            )
        }
        _ => return Err("DATED_RESULT_VIEW_UNSUPPORTED".into()),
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
