//! Independent descriptive event research uses the existing pinned dataset,
//! durable Research job, CPU lease, evidence store and authenticated cursor.
use super::{cursor, pair_sources::PinnedPortEvidence, pinned_dataset, result, *};
use okx_strategy_core::query_plan::CompositionRevisions;
use okx_strategy_core::{
    event_study::{
        CheckedEventStudy, EVENT_STUDY_VERSION, EventDistribution, EventObservation, EventOutcome,
        EventStudyResult, EventStudySpec, EventStudySummary,
    },
    stream::ClosedBar,
    time_series::ClosedRange,
};
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "okx.research.event-study-result/v1";
const CODE_VERSION: &str = "event-study/1.closed-condition-endpoint-return";
const PAGE_CAPACITY: usize = 50;
const QUALITY: &str = "counterfactual_closed_bar_only_publication_time_unverified";
const INVALID: &str = "EVENT_STUDY_RESULT_MANIFEST_INVALID";

pub(super) fn capabilities() -> Value {
    json!({
        "action":"event_study",
        "version":EVENT_STUDY_VERSION,
        "result_schema":SCHEMA,
        "source":"sha256_pinned_spot",
        "condition":"one_causal_boolean_or_event_projection",
        "outcome":"future_close_to_close_return_ratio",
        "horizon_bars":{"min":1,"max":1000},
        "max_bars":10000,
        "cohorts":["events","non_events","all_known_condition_baseline"],
        "frequency_denominator":"confirmed_outcomes",
        "quantile":"type_7",
        "result_views":["summary","export"],
        "summary_rows":"authenticated_cursor",
        "data_mode":"counterfactual",
        "historical_publication_verified":false,
        "statistical_significance_verified":false,
        "trading_authority":false,
    })
}

fn range(port: &JointPinnedPort) -> Result<ClosedRange, String> {
    ClosedRange::strict(port.start_ms, port.end_ms, port.timeframe_ms)
        .map_err(|reason| format!("event_study.range:{reason}"))
}

fn expected(port: &JointPinnedPort) -> pinned_dataset::PinnedExpected<'_> {
    pinned_dataset::PinnedExpected {
        instrument: &port.instrument,
        timeframe_ms: port.timeframe_ms,
        start_ms: port.start_ms,
        end_ms: port.end_ms,
    }
}

/// Compile before any dataset access. Verify the SHA tree before admission
/// without materializing all bars in a queued job.
pub(super) fn preflight(
    store: &ResearchArtifactStore,
    port: &JointPinnedPort,
    spec: &EventStudySpec,
) -> Result<(), String> {
    let range = range(port)?;
    CheckedEventStudy::compile(spec, range)?;
    let metadata = pinned_dataset::verify_pinned_graph_dataset(
        store,
        &port.artifact_id,
        &expected(port),
        10_000,
    )?;
    if metadata.bar_count as u64 != range.expected_bars {
        return Err("PINNED_DATASET_MISMATCH".into());
    }
    Ok(())
}

fn evaluate(
    store: &ResearchArtifactStore,
    port: &JointPinnedPort,
    spec: &EventStudySpec,
    mut cancelled: impl FnMut() -> bool,
) -> Result<(PinnedPortEvidence, EventStudyResult), String> {
    let range = range(port)?;
    let checked = CheckedEventStudy::compile(spec, range)?;
    if cancelled() {
        return Err("CANCELLED".into());
    }
    let dataset = pinned_dataset::load_pinned_graph_dataset(
        store,
        &port.artifact_id,
        &expected(port),
        10_000,
    )?;
    if dataset.metadata.bar_count as u64 != range.expected_bars {
        return Err("PINNED_DATASET_MISMATCH".into());
    }
    let source = PinnedPortEvidence::new(port, &dataset)?;
    let bars = dataset
        .bars
        .iter()
        .map(|bar| {
            Ok(ClosedBar {
                timestamp_ms: i64::try_from(bar.time)
                    .map_err(|_| "EVENT_STUDY_TIMESTAMP_OVERFLOW")?,
                open: Some(bar.open),
                high: Some(bar.high),
                low: Some(bar.low),
                close: Some(bar.close),
                volume: Some(bar.volume),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((source, checked.evaluate(&bars, cancelled)?))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EventStudyRoot {
    kind: String,
    schema: String,
    code_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_revisions: Option<CompositionRevisions>,
    quality: String,
    source: PinnedPortEvidence,
    study: EventStudySpec,
    summary: EventStudySummary,
    row_pages: Vec<ArtifactId>,
    total_rows: usize,
}

fn distribution_valid(value: &EventDistribution, count: usize) -> bool {
    let fields = [
        value.confirmed,
        value.horizon_unconfirmed,
        value.missing_endpoint,
        value.nonfinite_return,
        value.positive,
        value.negative,
        value.unchanged,
    ];
    value.eligible <= count
        && fields.iter().all(|&field| field <= count)
        && value.eligible
            == value.confirmed
                + value.horizon_unconfirmed
                + value.missing_endpoint
                + value.nonfinite_return
        && value.confirmed == value.positive + value.negative + value.unchanged
        && value.positive_frequency
            == (value.confirmed != 0).then(|| value.positive as f64 / value.confirmed as f64)
}

impl EventStudyRoot {
    fn port(&self) -> JointPinnedPort {
        JointPinnedPort {
            instrument: self.source.instrument.clone(),
            timeframe_ms: self.source.timeframe_ms,
            start_ms: self.source.start_ms,
            end_ms: self.source.end_ms,
            artifact_id: self.source.dataset_artifact.as_str().into(),
        }
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let summary = &self.summary;
        let count = self.total_rows;
        if self.kind != "event_study"
            || self.schema != SCHEMA
            || self.code_version != CODE_VERSION
            || self.quality != QUALITY
            || !(1..=10_000).contains(&count)
            || summary.range != range(&self.port())?
            || summary.range.expected_bars != count as u64
            || summary.horizon_bars != self.study.horizon_bars
            || summary.independent_samples_assumed
            || self.row_pages.len() != count.div_ceil(PAGE_CAPACITY)
            || summary.unknown_conditions > count
            || ![&summary.events, &summary.non_events, &summary.baseline]
                .iter()
                .all(|value| distribution_valid(value, count))
            || summary.events.eligible + summary.non_events.eligible != summary.baseline.eligible
            || summary.baseline.eligible + summary.unknown_conditions != count
            || summary.events.confirmed + summary.non_events.confirmed != summary.baseline.confirmed
            || summary.events.positive + summary.non_events.positive != summary.baseline.positive
            || summary.events.negative + summary.non_events.negative != summary.baseline.negative
            || summary.events.unchanged + summary.non_events.unchanged != summary.baseline.unchanged
            || summary.events.horizon_unconfirmed + summary.non_events.horizon_unconfirmed
                != summary.baseline.horizon_unconfirmed
            || summary.events.missing_endpoint + summary.non_events.missing_endpoint
                != summary.baseline.missing_endpoint
            || summary.events.nonfinite_return + summary.non_events.nonfinite_return
                != summary.baseline.nonfinite_return
            || summary.event_frequency
                != (summary.baseline.eligible != 0)
                    .then(|| summary.events.eligible as f64 / summary.baseline.eligible as f64)
        {
            return Err(INVALID.into());
        }
        CheckedEventStudy::compile(&self.study, summary.range)?;
        Ok(())
    }

    fn validate_row(&self, index: usize, row: &EventObservation) -> Result<(), String> {
        let range = self.summary.range;
        let expected = range.start_ms + (index as u64 + 1) * range.timeframe_ms;
        if row.decision_closed_ms != expected {
            return Err("EVENT_STUDY_RESULT_ROW_INVALID".into());
        }
        let future = index + usize::from(self.study.horizon_bars);
        let valid = match row.outcome {
            EventOutcome::HorizonUnconfirmed => future >= self.total_rows,
            EventOutcome::Confirmed {
                outcome_closed_ms,
                return_ratio,
            } => {
                future < self.total_rows
                    && return_ratio.is_finite()
                    && outcome_closed_ms
                        == expected + u64::from(self.study.horizon_bars) * range.timeframe_ms
            }
            EventOutcome::MissingEndpoint | EventOutcome::NonFiniteReturn => {
                future < self.total_rows
            }
        };
        if !valid {
            return Err("EVENT_STUDY_RESULT_ROW_INVALID".into());
        }
        Ok(())
    }
}

impl AnalyticsService {
    pub(super) async fn execute_event_study(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::EventStudy {
            dataset,
            study,
            data_mode,
            ..
        } = request
        else {
            return Err("EVENT_STUDY_REQUEST_KIND_MISMATCH".into());
        };
        if data_mode != ResearchDataMode::Counterfactual {
            return Err("EVENT_STUDY_HISTORICAL_PUBLICATION_UNVERIFIED".into());
        }
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                let (source, evaluated) = evaluate(&store, &dataset, &study, cancelled)?;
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
                let root = EventStudyRoot {
                    kind: "event_study".into(),
                    schema: SCHEMA.into(),
                    code_version: CODE_VERSION.into(),
                    operation_revisions: Some(CompositionRevisions::capture([&study.graph])),
                    quality: QUALITY.into(),
                    source,
                    study: *study,
                    summary: evaluated.summary,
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

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    expires_at_ms: Option<u64>,
    root: &EventStudyRoot,
    cursor: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    match view {
        ResearchResultView::Summary => {
            let offset = cursor.map_or(0, |token| token.offset);
            let mut rows: Vec<EventObservation> = result::read_page_window(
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
            result::trim_result_rows(&mut rows)?;
            let next_cursor = if offset + rows.len() < root.total_rows {
                Some(
                    cursor::Cursor::new(job_id, root_id, leaf_id, view, offset + rows.len(), None)
                        .encode(signing_key)?,
                )
            } else {
                None
            };
            Ok(json!({
                "view":"summary",
                "schema":SCHEMA,
                "job_id":job_id,
                "result_id":root_id,
                "expires_at_ms":expires_at_ms,
                "source":root.source,
                "quality":root.quality,
                "summary":root.summary,
                "returned_rows":rows.len(),
                "total_rows":root.total_rows,
                "rows":rows,
                "next_cursor":next_cursor,
                "trading_authority":false,
            }))
        }
        ResearchResultView::Export => {
            CompositionRevisions::require(root.operation_revisions.as_ref(), [&root.study.graph])?;
            if cursor.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            // Same pure evaluator, freshly verified source, every immutable
            // result row and aggregate checked. No venue or trading port.
            let (source, replayed) = evaluate(store, &root.port(), &root.study, || false)?;
            if source != root.source || replayed.summary != root.summary {
                return Err("EVENT_STUDY_REEXECUTION_MISMATCH".into());
            }
            for (index, page) in root.row_pages.iter().enumerate() {
                let rows: Vec<EventObservation> = result::read_bounded_evidence(store, page)?;
                let start = index * PAGE_CAPACITY;
                let end = (start + PAGE_CAPACITY).min(replayed.rows.len());
                if rows.as_slice() != &replayed.rows[start..end] {
                    return Err("EVENT_STUDY_REEXECUTION_MISMATCH".into());
                }
            }
            Ok(json!({
                "view":"export",
                "schema":"okx.research.event-study-export/v1",
                "job_id":job_id,
                "result_id":root_id,
                "expires_at_ms":expires_at_ms,
                "source":source,
                "study":root.study,
                "operation_revisions":root.operation_revisions,
                "summary":root.summary,
                "integrity":{
                    "source_checksum_verified":true,
                    "row_checksums_verified":true,
                    "operation_revisions_verified":true,"semantic_reexecution_verified":true,
                    "historical_publication_verified":false,
                    "statistical_significance_verified":false,
                },
                "total_rows":root.total_rows,
                "read_data_via":["summary"],
                "trading_authority":false,
            }))
        }
        _ => Err("EVENT_STUDY_RESULT_VIEW_UNSUPPORTED".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::independent_source::test_support::RecordedGet;

    #[tokio::test]
    async fn pinned_event_study_replays_exports_pages_and_never_fetches_public_data() {
        let transport = RecordedGet::new(vec![]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let prices = (0..60)
            .map(|index| if index % 2 == 0 { 100.0 } else { 96.0 })
            .collect::<Vec<_>>();
        let bars = super::super::joint_graph_tests::candles(&prices, 60_000);
        let (dataset, _) =
            super::super::joint_graph_tests::publish(&service, "BTC-USDT", 60_000, &bars);
        let request: ResearchRequest = serde_json::from_value(json!({
            "action":"event_study",
            "idempotency_key":"event-study-fixture",
            "dataset":dataset,
            "data_mode":"counterfactual",
            "study":{
                "version":EVENT_STUDY_VERSION,
                "graph":{"version":"okx.market.composition/v1","steps":[
                    {"id":"previous","op":"lag","input":"close","period":1},
                    {"id":"ratio","op":"divide_series","input":"close","other":"previous"},
                    {"id":"above","op":"greater_than","input":"ratio","threshold":0.97},
                    {"id":"event","op":"not","input":"above"}
                ],"result_steps":["event"]},
                "horizon_bars":1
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
        assert_eq!(page["summary"]["unknown_conditions"], 1);
        assert_eq!(page["summary"]["events"]["eligible"], 30);
        assert_eq!(page["summary"]["events"]["confirmed"], 29);
        assert_eq!(page["summary"]["events"]["positive"], 29);
        assert_eq!(page["summary"]["non_events"]["negative"], 29);
        assert_eq!(page["summary"]["baseline"]["positive_frequency"], 0.5);
        let next = service
            .research(ResearchRequest::Result {
                job_id: job.clone(),
                cursor: Some(page["next_cursor"].as_str().unwrap().into()),
                limit: 50,
                view: ResearchResultView::Summary,
            })
            .await
            .unwrap();
        assert_eq!(
            page["returned_rows"].as_u64().unwrap() + next["returned_rows"].as_u64().unwrap(),
            60
        );
        assert!(next["next_cursor"].is_null());
        let exported = service
            .research(ResearchRequest::Result {
                job_id: job.clone(),
                cursor: None,
                limit: 1,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(exported["integrity"]["semantic_reexecution_verified"], true);
        assert_eq!(exported["integrity"]["operation_revisions_verified"], true);
        assert_eq!(
            exported["operation_revisions"]["operations"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            exported["integrity"]["historical_publication_verified"],
            false
        );
        assert_eq!(exported["summary"], page["summary"]);
        let mut invalid: EventStudyRoot = result::read_bounded_evidence(
            &service.artifacts,
            &ArtifactId::try_from(artifact.clone()).unwrap(),
        )
        .unwrap();
        let revisions = invalid.operation_revisions.take();
        assert_eq!(
            project(
                &service.artifacts,
                &job,
                &artifact,
                &artifact,
                None,
                &invalid,
                None,
                1,
                ResearchResultView::Export,
                b"test-signing-key",
            )
            .unwrap_err(),
            "COMPOSITION_REVISIONS_UNAVAILABLE"
        );
        invalid.operation_revisions = revisions;
        invalid.summary.baseline.positive -= 1;
        invalid.summary.baseline.negative += 1;
        invalid.summary.baseline.positive_frequency = Some(
            invalid.summary.baseline.positive as f64 / invalid.summary.baseline.confirmed as f64,
        );
        assert_eq!(invalid.validate().unwrap_err(), INVALID);
        let mut referenced = std::collections::BTreeSet::new();
        service.artifact_graph(&artifact, &mut referenced).unwrap();
        assert!(referenced.contains(&dataset.artifact_id));
        assert!(transport.routes.lock().unwrap().is_empty());
        let (_, repeated) = super::super::joint_graph_tests::completed(&service, request).await;
        assert_eq!(repeated, artifact);
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}
