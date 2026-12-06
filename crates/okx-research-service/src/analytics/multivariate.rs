//! Verified pinned sources, native composition and immutable Research results.
//! No venue fetch, trading account, second evaluator or position model.
use super::{cursor, pair_sources::PinnedPortEvidence, pinned_dataset, result, *};
use okx_strategy_core::query_plan::CompositionRevisions;
use okx_strategy_core::{
    joint_series::{ClosedJoinCoverage, ClosedJoinGap, ClosedJoinPolicy},
    multivariate::{CheckedMultivariate, NativeGraphPort},
    query_plan::{SeriesStep, Unit},
    stream::ClosedBar,
    time_series::{ClosedAggregation, ClosedRange},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, num::NonZeroU64};

const SCHEMA: &str = "okx.research.multivariate-result/v1";
const CODE_VERSION: &str = "multivariate/1.native-grid-causal-composition";
const QUALITY: &str = "counterfactual_closed_bar_only_publication_time_unverified";
const INVALID: &str = "MULTIVARIATE_RESULT_MANIFEST_INVALID";
const PAGE_CAPACITY: usize = 50;
const RESPONSE_BYTES: usize = 10_240;

pub(super) fn capabilities() -> Value {
    json!({
        "action":"multivariate_study",
        "mcp_tool":"research.multivariate_study",
        "version":MULTIVARIATE_STUDY_VERSION,
        "result_schema":SCHEMA,
        "source":"sha256_pinned_spot",
        "max_ports":MAX_MULTIVARIATE_PORTS,
        "max_bars_each":MAX_MULTIVARIATE_BARS,
        "max_decision_bars":MAX_MULTIVARIATE_BARS,
        "port_units":["ratio","coefficient","boolean","event"],
        "join_policies":["exact_closed","last_completed"],
        "event_join":"exact_closed_only",
        "bivariate":"equal_evaluation_timeframes_exact_closed",
        "aggregation":"okx.research.closed-ohlcv/v1",
        "composition":"existing_causal_composition_v1",
        "data_mode":"counterfactual",
        "result_views":["summary","export"],
        "summary_rows":"authenticated_cursor",
        "export_recipe":"authenticated_cursor",
        "historical_publication_verified":false,
        "trading_authority":false,
    })
}

fn native_range(dataset: &JointPinnedPort) -> Result<ClosedRange, String> {
    ClosedRange::strict(dataset.start_ms, dataset.end_ms, dataset.timeframe_ms)
        .map_err(str::to_owned)
}

fn decision_range(study: &MultivariateStudySpec) -> Result<ClosedRange, String> {
    ClosedRange::strict(
        study.decision_start_ms,
        study.decision_end_ms,
        study.decision_timeframe_ms,
    )
    .map_err(str::to_owned)
}

pub(super) fn study_graphs(
    study: &MultivariateStudySpec,
) -> impl Iterator<Item = &okx_strategy_core::query_plan::CompositionRequest> {
    study
        .ports
        .iter()
        .map(|port| &port.graph)
        .chain(std::iter::once(&study.graph))
}

fn expected(dataset: &JointPinnedPort) -> pinned_dataset::PinnedExpected<'_> {
    pinned_dataset::PinnedExpected {
        instrument: &dataset.instrument,
        timeframe_ms: dataset.timeframe_ms,
        start_ms: dataset.start_ms,
        end_ms: dataset.end_ms,
    }
}

pub(super) fn compile(study: &MultivariateStudySpec) -> Result<CheckedMultivariate, String> {
    study.validate()?;
    let ports = study
        .ports
        .iter()
        .map(|port| {
            let join = match port.join {
                JointJoinPolicy::ExactClosed => ClosedJoinPolicy::ExactClosed,
                JointJoinPolicy::LastCompleted { max_age_ms } => ClosedJoinPolicy::LastCompleted {
                    max_age_ms: NonZeroU64::new(max_age_ms)
                        .ok_or("MULTIVARIATE_INVALID_MAX_AGE")?,
                },
            };
            Ok(NativeGraphPort {
                name: port.name.clone(),
                range: evaluation_range(port)?,
                graph: port.graph.clone(),
                join,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut checked =
        CheckedMultivariate::compile(decision_range(study)?, ports, study.graph.clone())?;
    for port in &study.ports {
        if let Some(aggregation) = aggregation(port)? {
            checked.reserve_source_transform(
                native_range(&port.dataset)?.expected_bars,
                aggregation.target().expected_bars,
            )?;
        }
    }
    Ok(checked)
}

fn aggregation(port: &MultivariateSourcePort) -> Result<Option<ClosedAggregation>, String> {
    port.aggregation
        .map(|spec| {
            ClosedAggregation::compile(native_range(&port.dataset)?, spec.timeframe_ms)
                .map_err(|error| error.reason_code().to_owned())
        })
        .transpose()
}

fn evaluation_range(port: &MultivariateSourcePort) -> Result<ClosedRange, String> {
    match aggregation(port)? {
        Some(checked) => Ok(checked.target()),
        None => native_range(&port.dataset),
    }
}

pub(super) fn aggregation_recipe(
    study: &MultivariateStudySpec,
) -> BTreeMap<&str, ClosedAggregationSpec> {
    study
        .ports
        .iter()
        .filter_map(|port| port.aggregation.map(|spec| (port.name.as_str(), spec)))
        .collect()
}

pub(super) fn preflight(
    store: &ResearchArtifactStore,
    study: &MultivariateStudySpec,
) -> Result<(), String> {
    compile(study)?;
    verify_sources(store, study)
}

pub(super) fn verify_sources(
    store: &ResearchArtifactStore,
    study: &MultivariateStudySpec,
) -> Result<(), String> {
    for port in &study.ports {
        let metadata = pinned_dataset::verify_pinned_graph_dataset(
            store,
            &port.dataset.artifact_id,
            &expected(&port.dataset),
            MAX_MULTIVARIATE_BARS as usize,
        )?;
        if metadata.bar_count as u64 != native_range(&port.dataset)?.expected_bars {
            return Err("PINNED_DATASET_MISMATCH".into());
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SourceEvidence {
    pub(super) source: PinnedPortEvidence,
    pub(super) unit: Unit,
    pub(super) coverage: ClosedJoinCoverage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PortObservation {
    value: Option<f64>,
    gap: Option<ClosedJoinGap>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    pub(super) closed_ms: u64,
    inputs: BTreeMap<String, PortObservation>,
    pub(super) outputs: BTreeMap<String, Option<f64>>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Evaluation {
    pub(super) sources: BTreeMap<String, SourceEvidence>,
    pub(super) output_units: BTreeMap<String, Unit>,
    pub(super) rows: Vec<Observation>,
}

fn evaluate(
    store: &ResearchArtifactStore,
    study: &MultivariateStudySpec,
    cancelled: impl FnMut() -> bool,
) -> Result<Evaluation, String> {
    evaluate_checked(store, study, compile(study)?, cancelled)
}

pub(super) fn evaluate_checked(
    store: &ResearchArtifactStore,
    study: &MultivariateStudySpec,
    checked: CheckedMultivariate,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Evaluation, String> {
    let mut verified = BTreeMap::new();
    let mut bars = BTreeMap::new();
    for port in &study.ports {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let dataset = pinned_dataset::load_pinned_graph_dataset(
            store,
            &port.dataset.artifact_id,
            &expected(&port.dataset),
            MAX_MULTIVARIATE_BARS as usize,
        )?;
        verified.insert(
            port.name.clone(),
            PinnedPortEvidence::new(&port.dataset, &dataset)?,
        );
        let native = dataset
            .bars
            .iter()
            .map(|bar| {
                Ok(ClosedBar {
                    timestamp_ms: i64::try_from(bar.time)
                        .map_err(|_| "MULTIVARIATE_TIMESTAMP_OVERFLOW")?,
                    open: Some(bar.open),
                    high: Some(bar.high),
                    low: Some(bar.low),
                    close: Some(bar.close),
                    volume: Some(bar.volume),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let native = match aggregation(port)? {
            Some(checked) => checked
                .evaluate(&native, &mut cancelled)
                .map_err(|error| error.reason_code().to_owned())?,
            None => native,
        };
        bars.insert(port.name.clone(), native);
    }
    let inputs = bars
        .iter()
        .map(|(name, bars)| (name.clone(), bars.as_slice()))
        .collect();
    let evaluated = checked.evaluate(&inputs, &mut cancelled)?;
    let sources = evaluated
        .ports
        .iter()
        .map(|(name, port)| {
            (
                name.clone(),
                SourceEvidence {
                    source: verified.remove(name).expect("checked source"),
                    unit: port.unit,
                    coverage: port.projection.coverage,
                },
            )
        })
        .collect();
    let output_units = evaluated
        .columns
        .iter()
        .map(|(name, column)| (name.clone(), column.unit))
        .collect();
    let range = evaluated.decision_range;
    let mut rows = Vec::with_capacity(range.expected_bars as usize);
    for index in 0..range.expected_bars as usize {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        rows.push(Observation {
            closed_ms: range.start_ms + (index as u64 + 1) * range.timeframe_ms,
            inputs: evaluated
                .ports
                .iter()
                .map(|(name, port)| {
                    (
                        name.clone(),
                        PortObservation {
                            value: port.projection.values[index],
                            gap: port.projection.gaps[index],
                        },
                    )
                })
                .collect(),
            outputs: evaluated
                .columns
                .iter()
                .map(|(name, column)| (name.clone(), column.values[index]))
                .collect(),
        });
    }
    Ok(Evaluation {
        sources,
        output_units,
        rows,
    })
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MultivariateRoot {
    kind: String,
    schema: String,
    code_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_revisions: Option<CompositionRevisions>,
    quality: String,
    study: MultivariateStudySpec,
    sources: BTreeMap<String, SourceEvidence>,
    output_units: BTreeMap<String, Unit>,
    row_pages: Vec<ArtifactId>,
    total_rows: usize,
}

fn valid_value(unit: Unit, value: Option<f64>) -> bool {
    value.is_none_or(|value| {
        value.is_finite()
            && (!matches!(unit, Unit::Boolean | Unit::Event) || matches!(value, 0.0 | 1.0))
    })
}

impl MultivariateRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        let range = decision_range(&self.study)?;
        let checked = compile(&self.study)?;
        let units = checked.port_units();
        if self.kind != "multivariate_study"
            || self.schema != SCHEMA
            || self.code_version != CODE_VERSION
            || self.quality != QUALITY
            || self.total_rows != range.expected_bars as usize
            || self.row_pages.len() != self.total_rows.div_ceil(PAGE_CAPACITY)
            || self.sources.len() != units.len()
            || &self.output_units != checked.output_units()
        {
            return Err(INVALID.into());
        }
        for port in &self.study.ports {
            let source = self.sources.get(&port.name).ok_or(INVALID)?;
            let evidence = &source.source;
            let coverage = source.coverage;
            let counts = [
                coverage.matched,
                coverage.no_completed,
                coverage.no_exact,
                coverage.missing_value,
                coverage.stale,
            ];
            if Some(&source.unit) != units.get(&port.name)
                || evidence.instrument != port.dataset.instrument
                || evidence.timeframe_ms != port.dataset.timeframe_ms
                || evidence.start_ms != port.dataset.start_ms
                || evidence.end_ms != port.dataset.end_ms
                || evidence.dataset_artifact.as_str() != port.dataset.artifact_id
                || coverage.decisions != self.total_rows
                || counts.iter().any(|&count| count > self.total_rows)
                || counts.iter().sum::<usize>() != self.total_rows
                || (coverage.matched == self.total_rows) != coverage.first_unavailable_ms.is_none()
                || coverage.first_unavailable_ms.is_some_and(|time| {
                    time <= range.start_ms
                        || time > range.end_ms
                        || !time.is_multiple_of(range.timeframe_ms)
                })
            {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }

    fn validate_row(&self, index: usize, row: &Observation) -> Result<(), String> {
        let range = decision_range(&self.study)?;
        if row.closed_ms != range.start_ms + (index as u64 + 1) * range.timeframe_ms
            || row.inputs.len() != self.sources.len()
            || row.outputs.len() != self.output_units.len()
        {
            return Err(INVALID.into());
        }
        for (name, observation) in &row.inputs {
            let unit = self.sources.get(name).ok_or(INVALID)?.unit;
            if observation.value.is_none() != observation.gap.is_some()
                || !valid_value(unit, observation.value)
            {
                return Err(INVALID.into());
            }
        }
        for (name, value) in &row.outputs {
            if !valid_value(*self.output_units.get(name).ok_or(INVALID)?, *value) {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }
}

impl AnalyticsService {
    pub(super) async fn execute_multivariate_study(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_multivariate_study()?;
        let ResearchRequest::MultivariateStudy { study, .. } = request else {
            return Err("MULTIVARIATE_REQUEST_KIND_MISMATCH".into());
        };
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                let evaluated = evaluate(&store, &study, cancelled)?;
                let mut row_pages = Vec::new();
                for page in evaluated.rows.chunks(PAGE_CAPACITY) {
                    if cancelled() {
                        return Err("CANCELLED".into());
                    }
                    let (id, _) = store
                        .publish_evidence(&page)
                        .map_err(|error| error.to_string())?;
                    row_pages.push(ArtifactId::try_from(id).map_err(|error| error.to_string())?);
                }
                let root = MultivariateRoot {
                    kind: "multivariate_study".into(),
                    schema: SCHEMA.into(),
                    code_version: CODE_VERSION.into(),
                    operation_revisions: Some(CompositionRevisions::capture(study_graphs(&study))),
                    quality: QUALITY.into(),
                    study: *study,
                    sources: evaluated.sources,
                    output_units: evaluated.output_units,
                    row_pages,
                    total_rows: evaluated.rows.len(),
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

/// Export the exact formula in bounded, ordered pieces, including the
/// projection ordinal; a 9-graph declaration need not fit one MCP response.
#[derive(Serialize)]
pub(super) struct RecipeStep<'a> {
    port: Option<&'a str>,
    step_index: usize,
    step: &'a SeriesStep,
    result_ordinal: Option<usize>,
}

pub(super) fn recipe_steps(study: &MultivariateStudySpec) -> Vec<RecipeStep<'_>> {
    study
        .ports
        .iter()
        .map(|port| (Some(port.name.as_str()), &port.graph))
        .chain(std::iter::once((None, &study.graph)))
        .flat_map(|(port, graph)| {
            graph
                .steps
                .iter()
                .enumerate()
                .map(move |(step_index, step)| RecipeStep {
                    port,
                    step_index,
                    step,
                    result_ordinal: graph.result_steps.iter().position(|name| name == &step.id),
                })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn bounded_page<T: Serialize>(
    mut header: Value,
    mut rows: Vec<T>,
    total: usize,
    offset: usize,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    loop {
        let next = if offset + rows.len() < total {
            Some(
                cursor::Cursor::new(job_id, root_id, leaf_id, view, offset + rows.len(), None)
                    .encode(signing_key)?,
            )
        } else {
            None
        };
        header["rows"] = serde_json::to_value(&rows).map_err(|error| error.to_string())?;
        header["returned_rows"] = json!(rows.len());
        header["total_rows"] = json!(total);
        header["next_cursor"] = json!(next);
        if serde_json::to_vec(&header)
            .map_err(|error| error.to_string())?
            .len()
            <= RESPONSE_BYTES
        {
            return Ok(header);
        }
        if rows.len() <= 1 {
            return Err("RESULT_ROW_TOO_LARGE".into());
        }
        rows.pop();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    expires_at_ms: Option<u64>,
    root: &MultivariateRoot,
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
        "schema":SCHEMA,
        "job_id":job_id,
        "result_id":root_id,
        "expires_at_ms":expires_at_ms,
        "quality":root.quality,
        "decision_range":decision_range(&root.study)?,
        "sources":root.sources,
        "output_units":root.output_units,
        "trading_authority":false,
    });
    match view {
        ResearchResultView::Summary => {
            let rows: Vec<Observation> = result::read_page_window(
                store,
                &root.row_pages,
                root.total_rows,
                PAGE_CAPACITY,
                offset,
                limit,
                cursor.is_some(),
            )?;
            for (index, row) in rows.iter().enumerate() {
                root.validate_row(offset + index, row)?;
            }
            header["view"] = json!("summary");
            bounded_page(
                header,
                rows,
                root.total_rows,
                offset,
                job_id,
                root_id,
                leaf_id,
                view,
                signing_key,
            )
        }
        ResearchResultView::Export => {
            CompositionRevisions::require(
                root.operation_revisions.as_ref(),
                study_graphs(&root.study),
            )?;
            let steps = recipe_steps(&root.study);
            if offset >= steps.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            // Fresh verification of every original SHA source and result row.
            let replayed = evaluate(store, &root.study, || false)?;
            if replayed.sources != root.sources
                || replayed.output_units != root.output_units
                || replayed.rows.len() != root.total_rows
            {
                return Err("MULTIVARIATE_REEXECUTION_MISMATCH".into());
            }
            for (index, page) in root.row_pages.iter().enumerate() {
                let rows: Vec<Observation> = result::read_bounded_evidence(store, page)?;
                let start = index * PAGE_CAPACITY;
                let end = (start + PAGE_CAPACITY).min(replayed.rows.len());
                if rows.as_slice() != &replayed.rows[start..end] {
                    return Err("MULTIVARIATE_REEXECUTION_MISMATCH".into());
                }
            }
            header["schema"] = json!("okx.research.multivariate-export/v1");
            header["view"] = json!("export");
            header["version"] = json!(root.study.version);
            header["composition_version"] = json!(root.study.graph.version);
            header["aggregations"] = json!(aggregation_recipe(&root.study));
            header["joins"] = json!(
                root.study
                    .ports
                    .iter()
                    .map(|port| (&port.name, port.join))
                    .collect::<BTreeMap<_, _>>()
            );
            header["operation_revisions"] = json!(root.operation_revisions);
            header["integrity"] = json!({
                "source_checksums_verified":true,
                "row_checksums_verified":true,
                "operation_revisions_verified":true,"semantic_reexecution_verified":true,
                "historical_publication_verified":false,
            });
            header["total_observations"] = json!(root.total_rows);
            let total = steps.len();
            let rows = steps
                .into_iter()
                .skip(offset)
                .take(limit as usize)
                .collect();
            bounded_page(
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
        _ => Err("MULTIVARIATE_RESULT_VIEW_UNSUPPORTED".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::independent_source::test_support::RecordedGet;

    #[tokio::test]
    async fn aggregation_is_an_explicit_verified_port_transform() {
        let transport = RecordedGet::new(vec![]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let prices = (0..60).map(|i| 100.0 + f64::from(i)).collect::<Vec<_>>();
        let bars = super::super::joint_graph_tests::candles(&prices, 60_000);
        let (dataset, _) =
            super::super::joint_graph_tests::publish(&service, "BTC-USDT", 60_000, &bars);
        let native = json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"ret","op":"returns_series","input":"close"}],
            "result_steps":["ret"]
        });
        let mut wire = json!({
            "action":"multivariate_study",
            "idempotency_key":"aggregation-fixture",
            "data_mode":"counterfactual",
            "study":{
                "version":MULTIVARIATE_STUDY_VERSION,
                "decision_timeframe_ms":180000,
                "decision_start_ms":0,
                "decision_end_ms":3600000,
                "ports":[{"name":"btc","dataset":dataset,"graph":native,
                    "join":{"kind":"exact_closed"},
                    "aggregation":{"version":"okx.research.closed-ohlcv/v1","timeframe_ms":180000}}],
                "graph":{"version":"okx.market.composition/v1","steps":[
                    {"id":"net","op":"scale_series","input":"btc","factor":1}
                ],"result_steps":["net"]}
            }
        });
        let request: ResearchRequest = serde_json::from_value(wire.clone()).unwrap();
        assert!(request.valid());
        let (job, artifact) =
            super::super::joint_graph_tests::completed(&service, request).await;
        let page = service
            .research(ResearchRequest::Result {
                job_id: job.clone(),
                cursor: None,
                limit: 50,
                view: ResearchResultView::Summary,
            })
            .await
            .unwrap();
        assert_eq!(page["total_rows"], 20);
        assert!(page["rows"][0]["outputs"]["net"].is_null());
        let actual = page["rows"][1]["outputs"]["net"].as_f64().unwrap();
        assert!((actual - (105.0 / 102.0 - 1.0)).abs() < 1e-12);
        let export = service
            .research(ResearchRequest::Result {
                job_id: job,
                cursor: None,
                limit: 50,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
        assert_eq!(export["aggregations"]["btc"]["timeframe_ms"], 180000);
        let mut referenced = std::collections::BTreeSet::new();
        service.artifact_graph(&artifact, &mut referenced).unwrap();
        assert!(referenced.contains(&dataset.artifact_id));
        wire["study"]["ports"][0]["aggregation"]["timeframe_ms"] = json!(900000);
        wire["study"]["ports"][0]["dataset"]["start_ms"] = json!(60000);
        let invalid: ResearchRequest = serde_json::from_value(wire).unwrap();
        assert!(!invalid.valid());
        assert!(transport.routes.lock().unwrap().is_empty());
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn pinned_multivariate_job_replays_pages_and_retains_all_sources() {
        let transport = RecordedGet::new(vec![]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let prices = (0..60).map(|i| 100.0 + f64::from(i)).collect::<Vec<_>>();
        let bars = super::super::joint_graph_tests::candles(&prices, 60_000);
        let ports = ["BTC-USDT", "ETH-USDT", "SOL-USDT"]
            .into_iter()
            .map(|instrument| {
                super::super::joint_graph_tests::publish(&service, instrument, 60_000, &bars).0
            })
            .collect::<Vec<_>>();
        let native = json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"ret","op":"returns_series","input":"close"}],
            "result_steps":["ret"]
        });
        let request: ResearchRequest = serde_json::from_value(json!({
            "action":"multivariate_study",
            "idempotency_key":"multivariate-fixture",
            "data_mode":"counterfactual",
            "study":{
                "version":MULTIVARIATE_STUDY_VERSION,
                "decision_timeframe_ms":60000,
                "decision_start_ms":0,
                "decision_end_ms":3600000,
                "ports":[
                    {"name":"btc","dataset":ports[0],"graph":native,"join":{"kind":"exact_closed"}},
                    {"name":"eth","dataset":ports[1],"graph":native,"join":{"kind":"exact_closed"}},
                    {"name":"sol","dataset":ports[2],"graph":native,"join":{"kind":"exact_closed"}}
                ],
                "graph":{"version":"okx.market.composition/v1","steps":[
                    {"id":"sum","op":"add_series","input":"btc","other":"eth"},
                    {"id":"net","op":"subtract_series","input":"sum","other":"sol"}
                ],"result_steps":["net"]}
            }
        }))
        .unwrap();
        assert!(request.valid());
        let (job, artifact) =
            super::super::joint_graph_tests::completed(&service, request.clone()).await;
        let page = service
            .research(ResearchRequest::Result {
                job_id: job.clone(),
                cursor: None,
                limit: 50,
                view: ResearchResultView::Summary,
            })
            .await
            .unwrap();
        assert_eq!(page["total_rows"], 60);
        assert!(page["rows"][0]["outputs"]["net"].is_null());
        let actual = page["rows"][1]["outputs"]["net"].as_f64().unwrap();
        assert!((actual - (101.0 / 100.0 - 1.0)).abs() < 1e-12);
        let mut count = page["returned_rows"].as_u64().unwrap();
        let mut cursor = page["next_cursor"].as_str().map(str::to_owned);
        while let Some(token) = cursor {
            let next = service
                .research(ResearchRequest::Result {
                    job_id: job.clone(),
                    cursor: Some(token),
                    limit: 50,
                    view: ResearchResultView::Summary,
                })
                .await
                .unwrap();
            count += next["returned_rows"].as_u64().unwrap();
            cursor = next["next_cursor"].as_str().map(str::to_owned);
        }
        assert_eq!(count, 60);
        let export = service
            .research(ResearchRequest::Result {
                job_id: job.clone(),
                cursor: None,
                limit: 1,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
        assert!(export["aggregations"].as_object().unwrap().is_empty());
        assert_eq!(export["total_rows"], 5);
        let second = service
            .research(ResearchRequest::Result {
                job_id: job,
                cursor: Some(export["next_cursor"].as_str().unwrap().into()),
                limit: 50,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(second["returned_rows"], 4);
        assert!(second["next_cursor"].is_null());
        let mut referenced = std::collections::BTreeSet::new();
        service.artifact_graph(&artifact, &mut referenced).unwrap();
        for port in ports {
            assert!(referenced.contains(&port.artifact_id));
        }
        assert!(transport.routes.lock().unwrap().is_empty());
        let (_, repeated) = super::super::joint_graph_tests::completed(&service, request).await;
        assert_eq!(repeated, artifact);
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}
