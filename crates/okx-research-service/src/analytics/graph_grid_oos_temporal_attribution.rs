//! Explain where the original train-selected GraphGrid winner earned or lost
//! its continuous holdout PnL. Exactly three chronological, non-overlapping
//! slices of ONE original OOS ledger; no window-specific portfolio reset,
//! model selection, resampling, or new market source.
use super::*;
use okx_research::graph_grid_oos_temporal::{
    GraphGridOosTemporalResult, GraphGridOosTemporalSourceCase, preflight_graph_grid_oos_temporal,
    run_graph_grid_oos_temporal,
};

pub(super) const ROOT_SCHEMA: &str = "okx.research.graph-grid-oos-temporal/v1";
const MAX_WINDOWS: usize = 3;
const MAX_RESPONSE_BYTES: usize = 14_336;

fn invalid() -> String {
    "GRAPH_GRID_OOS_TEMPORAL_SOURCE_INVALID".into()
}

#[derive(serde::Serialize, serde::Deserialize)]
enum TemporalSchema {
    #[serde(rename = "okx.research.graph-grid-oos-temporal/v1")]
    V1,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum TemporalKind {
    #[serde(rename = "graph_grid_oos_temporal_attribution")]
    Attribution,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TemporalRoot {
    schema: TemporalSchema,
    kind: TemporalKind,
    producer: Option<crate::producer::Producer>,
    pub(super) source_oos_cost_stress_job_id: String,
    pub(super) source_oos_cost_stress_artifact: String,
    pub(super) source_oos_result_hash: String,
    pub(super) source_cost_stress_artifact: String,
    pub(super) source_grid_artifact: String,
    pub(super) selection_artifact: String,
    pub(super) dataset_artifact: String,
    pub(super) report: GraphGridOosTemporalResult,
    original_grid_selection_unchanged: bool,
    oos_ranking_performed: bool,
    selection_uses_holdout: bool,
    trading_authority: bool,
    historical_publication_verified: bool,
    statistical_significance_verified: bool,
}

impl TemporalRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        const BAD: &str = "GRAPH_GRID_OOS_TEMPORAL_RESULT_INVALID";
        let report = &self.report;
        let hash = |s: &str| ArtifactId::try_from(s).is_ok();
        if !self.original_grid_selection_unchanged
            || self.oos_ranking_performed
            || self.selection_uses_holdout
            || self.trading_authority
            || self.historical_publication_verified
            || self.statistical_significance_verified
            || report.schema != ROOT_SCHEMA
            || report.evidence_scope != "continuous_selected_winner_oos_equity_attribution"
            || report.replay_code_version.is_empty()
            || !report.original_grid_selection_unchanged
            || report.oos_ranking_performed
            || report.selection_uses_holdout
            || !report.temporal_attribution_reconciled
            || !report.selected_original_oos_semantic_reexecution_verified
            || report.full_original_grid_oos_semantic_reexecution_verified
            || report.semantic_reexecution_verified
            || report.trading_authority
            || report.statistical_significance_verified
            || report.historical_publication_verified
            || report.windows.len() != MAX_WINDOWS
            || !(1..=4).contains(&report.scenarios.len())
            || self.source_oos_cost_stress_job_id.is_empty()
            || report.frozen_selected_variant_id.is_empty()
            || [
                &self.source_oos_cost_stress_artifact,
                &self.source_oos_result_hash,
                &self.source_cost_stress_artifact,
                &self.source_grid_artifact,
                &self.selection_artifact,
                &self.dataset_artifact,
                &report.result_hash,
                &report.baseline_execution_hash,
                &report.baseline_holdout_result_hash,
                &report.baseline_selection_hash,
                &report.baseline_holdout_dataset_hash,
                &report.frozen_selected_graph_hash,
            ]
            .iter()
            .any(|id| !hash(id))
        {
            return Err(BAD.into());
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut pairs = std::collections::BTreeSet::new();
        for case in &report.scenarios {
            if case.id.is_empty()
                || !ids.insert(&case.id)
                || !pairs.insert((case.taker_fee_delta_bps, case.slippage_delta_bps))
                || (case.taker_fee_delta_bps == 0 && case.slippage_delta_bps == 0)
                || case.taker_fee_delta_bps > 1000
                || case.slippage_delta_bps > 1000
                || !hash(&case.expected_holdout_result_hash)
            {
                return Err(BAD.into());
            }
        }
        let mut expected = report.split_index;
        let mut previous_end = None;
        for (index, window) in report.windows.iter().enumerate() {
            if window.start_bar_index != expected
                || window.end_bar_index <= expected
                || window.segment_index != index
                || window.bar_count != window.end_bar_index - window.start_bar_index
                || window.end_time_ms_exclusive <= window.start_time_ms
                || previous_end.is_some_and(|end| end != window.start_time_ms)
                || window.scenarios.len() != report.scenarios.len()
                || !hash(&window.prefix_dataset_hash)
                || !hash(&window.segment_hash)
                || !valid_metrics(&window.baseline)
            {
                return Err(BAD.into());
            }
            for (recorded, source) in window.scenarios.iter().zip(&report.scenarios) {
                if recorded.id != source.id
                    || recorded.taker_fee_delta_bps != source.taker_fee_delta_bps
                    || recorded.slippage_delta_bps != source.slippage_delta_bps
                    || !recorded.pnl_delta_from_baseline.is_finite()
                    || !hash(&recorded.scenario_hash)
                    || !valid_metrics(&recorded.metrics)
                {
                    return Err(BAD.into());
                }
            }
            expected = window.end_bar_index;
            previous_end = Some(window.end_time_ms_exclusive);
        }
        Ok(())
    }
}

fn valid_metrics(
    metrics: &okx_research::graph_grid_oos_temporal::GraphGridOosTemporalMetrics,
) -> bool {
    metrics.start_nav.is_finite()
        && metrics.end_nav.is_finite()
        && metrics.pnl.is_finite()
        && metrics.fees.is_finite()
        && metrics.fees >= 0.0
        && metrics
            .max_drawdown
            .is_none_or(|x| x.is_finite() && x >= 0.0)
}

pub(super) struct VerifiedTemporalSource {
    pub(super) source_job_id: String,
    pub(super) source_root_id: String,
    pub(super) oos: graph_grid_oos_cost_stress::VerifiedOosSource,
    pub(super) native_cases: Vec<GraphGridOosTemporalSourceCase>,
    pub(super) source_oos_result_hash: String,
}

impl AnalyticsService {
    pub(super) fn verified_graph_grid_oos_temporal_source(
        &self,
        reference: &CompareResultRef,
    ) -> Result<VerifiedTemporalSource, String> {
        let job = self.jobs.get(&reference.job_id)?;
        if job.state != jobs::State::Completed
            || job.artifact.as_deref() != Some(reference.result_id.as_str())
        {
            return Err("GRAPH_GRID_OOS_TEMPORAL_JOB_NOT_COMPLETED_OR_MISMATCH".into());
        }
        let root: graph_grid_oos_cost_stress::OosStressRoot =
            result::read_verified_result(&self.artifacts, &reference.result_id)?;
        root.validate()?;
        let report = &root.report;
        if report.replay_code_version != replay::CAUSAL_REPLAY_VERSION {
            return Err(invalid());
        }
        let cost_ref = CompareResultRef {
            job_id: root.source_cost_stress_job_id.clone(),
            result_id: root.source_cost_stress_artifact.clone(),
        };
        let oos = self.verified_oos_cost_stress_source(&cost_ref)?;
        let original_train_hash =
            okx_research::canonical_sha256(&oos.grid.frozen).map_err(|_| invalid())?;
        if root.source_grid_artifact != oos.grid.source_root_id
            || root.dataset_artifact != oos.grid.dataset_id
            || root.grid_input_artifact != oos.grid.grid_input_id
            || root.selection_artifact != oos.grid.selection_id
            || root.input_scenarios != oos.input_scenarios
            || report.baseline_selection_hash != original_train_hash
            || report.baseline_holdout_result_hash != oos.original_selected_holdout_hash
            || Some(report.frozen_selected_variant_id.as_str())
                != oos.grid.frozen.selected_variant_id.as_deref()
        {
            return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
        }
        let source_cases = &report.scenarios;
        if source_cases.len() != oos.input_scenarios.len() {
            return Err(invalid());
        }
        let mut native_cases = Vec::with_capacity(source_cases.len());
        for (source, scenario) in source_cases.iter().zip(oos.input_scenarios.iter()) {
            if source.id != scenario.id
                || source.taker_fee_delta_bps != scenario.taker_fee_delta_bps
                || source.slippage_delta_bps != scenario.slippage_delta_bps
            {
                return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
            }
            native_cases.push(GraphGridOosTemporalSourceCase {
                id: scenario.id.clone(),
                taker_fee_delta_bps: scenario.taker_fee_delta_bps,
                slippage_delta_bps: scenario.slippage_delta_bps,
                expected_holdout_result_hash: source.holdout_result_hash.clone(),
            });
        }
        preflight_graph_grid_oos_temporal(
            &oos.grid.admission,
            &oos.grid.frozen,
            native_cases.len(),
        )?;
        Ok(VerifiedTemporalSource {
            source_job_id: reference.job_id.clone(),
            source_root_id: reference.result_id.clone(),
            oos,
            native_cases,
            source_oos_result_hash: report.result_hash.clone(),
        })
    }

    pub(super) fn preflight_graph_grid_oos_temporal_attribution(
        &self,
        reference: &CompareResultRef,
    ) -> Result<(), String> {
        self.verified_graph_grid_oos_temporal_source(reference)
            .map(|_| ())
    }

    pub(super) async fn execute_graph_grid_oos_temporal_attribution(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::GraphGridOosTemporalAttribution { source, .. } = request else {
            return Err("GRAPH_GRID_OOS_TEMPORAL_INVALID_REQUEST".into());
        };
        let service = self.clone();
        self.cpu
            .run(cancel.clone(), move |token| {
                let verified = service.verified_graph_grid_oos_temporal_source(&source)?;
                let cancelled = || token.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let grid = &verified.oos.grid;
                let pinned = pinned_dataset::load_pinned_dataset(
                    &service.artifacts,
                    &grid.dataset_id,
                    &pinned_dataset::PinnedExpected {
                        instrument: &grid.instrument,
                        timeframe_ms: grid.timeframe_ms,
                        start_ms: grid.start_ms,
                        end_ms: grid.end_ms,
                    },
                )?;
                if !matches!(pinned.metadata.mechanics, replay::Mechanics::Spot)
                    || pinned.metadata.dataset_id != grid.dataset_id
                {
                    return Err(invalid());
                }
                let report = run_graph_grid_oos_temporal(
                    &pinned.bars,
                    &grid.execution,
                    &grid.admission,
                    &grid.frozen,
                    &verified.oos.original_selected_holdout_hash,
                    &verified.native_cases,
                    &cancelled,
                )?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let root = TemporalRoot {
                    schema: TemporalSchema::V1,
                    kind: TemporalKind::Attribution,
                    producer: service.producer.clone(),
                    source_oos_cost_stress_job_id: verified.source_job_id,
                    source_oos_cost_stress_artifact: verified.source_root_id,
                    source_oos_result_hash: verified.source_oos_result_hash,
                    source_cost_stress_artifact: verified.oos.cost_stress_root_id.clone(),
                    source_grid_artifact: grid.source_root_id.clone(),
                    selection_artifact: grid.selection_id.clone(),
                    dataset_artifact: grid.dataset_id.clone(),
                    report,
                    original_grid_selection_unchanged: true,
                    oos_ranking_performed: false,
                    selection_uses_holdout: false,
                    trading_authority: false,
                    historical_publication_verified: false,
                    statistical_significance_verified: false,
                };
                root.validate()?;
                service
                    .artifacts
                    .publish_evidence(&root)
                    .map(|pair| pair.0)
                    .map_err(|err| err.to_string())
            })
            .await
    }
}

/// The report is descriptive attribution of one continuous ledger, not an
/// independently fitted or reset portfolio for each window.
#[derive(serde::Serialize)]
struct Metadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    source_oos_cost_stress_artifact: &'a str,
    source_oos_result_hash: &'a str,
    selection_artifact: &'a str,
    dataset_artifact: &'a str,
    frozen_selected_variant_id: &'a str,
    split_index: usize,
    result_hash: &'a str,
    baseline_execution_hash: &'a str,
    temporal_attribution_reconciled: bool,
    window_ledger_mode: &'static str,
    oos_ranking_performed: bool,
    selection_uses_holdout: bool,
    trading_authority: bool,
}

#[derive(serde::Serialize)]
struct SummaryPage<'a> {
    view: &'static str,
    metadata: Metadata<'a>,
    windows: &'a [okx_research::graph_grid_oos_temporal::GraphGridOosTemporalSegment],
    returned_rows: usize,
    total_rows: usize,
    next_cursor: (),
}

#[derive(serde::Serialize)]
struct DerivedIntegrity {
    quality: result::DerivedExportQuality,
    checksums_verified: bool,
    source_manifest_verified: bool,
    frozen_train_selection_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    original_train_selection_lineage_verified: Option<bool>,
    continuous_holdout_attribution_reconciled: bool,
    selected_original_oos_semantic_reexecution_verified: bool,
    full_original_grid_oos_semantic_reexecution_verified: bool,
    semantic_reexecution_verified: bool,
    semantic_reexecution_scope: &'static str,
    reason_code: Option<result::DerivedExportReason>,
    historical_publication_verified: bool,
    statistical_significance_verified: bool,
}

#[derive(serde::Serialize)]
struct DerivedExport<'a> {
    schema: &'static str,
    view: &'static str,
    job_id: &'a str,
    result_id: &'a str,
    source_oos_cost_stress_artifact: &'a str,
    source_oos_result_hash: &'a str,
    selection_artifact: &'a str,
    dataset_artifact: &'a str,
    frozen_selected_variant_id: &'a str,
    result_hash: &'a str,
    total_rows: usize,
    integrity: DerivedIntegrity,
    side_effects: &'static str,
    trading_authority: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    service: &AnalyticsService,
    job_id: &str,
    root_id: &str,
    expires_at_ms: Option<u64>,
    root: &TemporalRoot,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    const BAD: &str = "GRAPH_GRID_OOS_TEMPORAL_RESULT_INVALID";
    root.validate()?;
    let report = &root.report;
    let windows = &report.windows;
    let cases = &report.scenarios;
    let metadata = Metadata {
        job_id,
        artifact: root_id,
        expires_at_ms,
        source_oos_cost_stress_artifact: root.source_oos_cost_stress_artifact.as_str(),
        source_oos_result_hash: root.source_oos_result_hash.as_str(),
        selection_artifact: root.selection_artifact.as_str(),
        dataset_artifact: root.dataset_artifact.as_str(),
        frozen_selected_variant_id: report.frozen_selected_variant_id.as_str(),
        split_index: report.split_index,
        result_hash: report.result_hash.as_str(),
        baseline_execution_hash: report.baseline_execution_hash.as_str(),
        temporal_attribution_reconciled: true,
        window_ledger_mode: "partition_continuous_holdout_equity_and_trades",
        oos_ranking_performed: false,
        selection_uses_holdout: false,
        trading_authority: false,
    };
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        return serde_json::to_value(SummaryPage {
            view: "summary",
            metadata,
            windows,
            returned_rows: windows.len(),
            total_rows: windows.len(),
            next_cursor: (),
        })
        .map_err(|_| BAD.into());
    }
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        // Archived reports remain readable without running an old ledger
        // through a different numerical kernel. Verify the content-addressed
        // source chain, but explicitly decline today's semantic proof.
        let recorded_version = report.replay_code_version.as_str();
        if recorded_version != replay::CAUSAL_REPLAY_VERSION {
            let source_id = root.source_oos_cost_stress_artifact.as_str();
            let source_job_id = root.source_oos_cost_stress_job_id.as_str();
            let source_job = service.jobs.get(source_job_id)?;
            if source_job.state != jobs::State::Completed
                || source_job.artifact.as_deref() != Some(source_id)
            {
                return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
            }
            let source: graph_grid_oos_cost_stress::OosStressRoot =
                result::read_verified_result(&service.artifacts, source_id)?;
            source.validate()?;
            if source.report.replay_code_version != recorded_version
                || source.report.result_hash != root.source_oos_result_hash
                || source.report.baseline_holdout_result_hash != report.baseline_holdout_result_hash
                || source.report.frozen_selected_variant_id != report.frozen_selected_variant_id
                || source.report.frozen_selected_graph_hash != report.frozen_selected_graph_hash
                || source.report.split_index != report.split_index
                || source.source_cost_stress_artifact != root.source_cost_stress_artifact
                || source.selection_artifact != root.selection_artifact
                || source.dataset_artifact != root.dataset_artifact
            {
                return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
            }
            graph_grid_oos_cost_stress::verify_archived_oos_source(
                service,
                &source,
                recorded_version,
            )?;
            let source_cases = &source.report.scenarios;
            if source_cases.len() != cases.len() {
                return Err(BAD.into());
            }
            for (derived, original) in cases.iter().zip(source_cases) {
                if derived.id != original.id
                    || derived.taker_fee_delta_bps != original.taker_fee_delta_bps
                    || derived.slippage_delta_bps != original.slippage_delta_bps
                    || derived.expected_holdout_result_hash != original.holdout_result_hash
                {
                    return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
                }
            }
            return serde_json::to_value(DerivedExport {
                schema: "okx.research.graph-grid-oos-temporal-export/v1",
                view: "export",
                job_id,
                result_id: root_id,
                source_oos_cost_stress_artifact: source_id,
                source_oos_result_hash: root.source_oos_result_hash.as_str(),
                selection_artifact: root.selection_artifact.as_str(),
                dataset_artifact: root.dataset_artifact.as_str(),
                frozen_selected_variant_id: report.frozen_selected_variant_id.as_str(),
                result_hash: report.result_hash.as_str(),
                total_rows: windows.len(),
                integrity: DerivedIntegrity {
                    quality: result::DerivedExportQuality::NotVerified,
                    checksums_verified: true,
                    source_manifest_verified: true,
                    frozen_train_selection_verified: false,
                    original_train_selection_lineage_verified: Some(true),
                    continuous_holdout_attribution_reconciled: false,
                    selected_original_oos_semantic_reexecution_verified: false,
                    full_original_grid_oos_semantic_reexecution_verified: false,
                    semantic_reexecution_verified: false,
                    semantic_reexecution_scope: "frozen_winner_continuous_oos_temporal_attribution_only",
                    reason_code: Some(result::DerivedExportReason::ReplayVersionUnsupported),
                    historical_publication_verified: false,
                    statistical_significance_verified: false,
                },
                side_effects: "none",
                trading_authority: false,
            }).map_err(|_| BAD.into());
        }
        let reference = CompareResultRef {
            job_id: root.source_oos_cost_stress_job_id.as_str().to_owned(),
            result_id: root.source_oos_cost_stress_artifact.as_str().to_owned(),
        };
        let checked = service.verified_graph_grid_oos_temporal_source(&reference)?;
        if root.source_oos_result_hash != checked.source_oos_result_hash
            || root.dataset_artifact != checked.oos.grid.dataset_id
            || root.selection_artifact != checked.oos.grid.selection_id
        {
            return Err("GRAPH_GRID_OOS_TEMPORAL_SOURCE_MISMATCH".into());
        }
        const PROOF_BARS: u64 = 8192;
        const PROOF_WORK: u64 = 65536;
        let grid = &checked.oos.grid;
        let winner = grid.frozen.selected_variant_id.as_deref().ok_or(BAD)?;
        let selected = grid
            .admission
            .candidates()
            .iter()
            .find(|candidate| candidate.variant_id() == winner)
            .ok_or(BAD)?;
        let bars = grid.admission.declared_bars();
        let compiled = okx_analysis::query_plan::CheckedComposition::compile(
            selected.graph().graph.clone(),
            bars,
        )
        .map_err(|_| BAD)?;
        let selected_work = compiled.estimated_work_units(bars).map_err(|_| BAD)?;
        let factor = (checked.native_cases.len() as u64).checked_add(1);
        // Match native preflight: one ledger-attribution pass per replay and
        // three fixed prefix-hash passes beyond full replay and train work.
        let total_work = factor.and_then(|count| {
            let attribution_work = bars.checked_mul(count)?;
            let prefix_work = bars.checked_mul(3)?;
            selected_work
                .checked_mul(count)?
                .checked_add(grid.admission.declared_work_units())?
                .checked_add(attribution_work)?
                .checked_add(prefix_work)
        });
        let proof_ready = bars <= PROOF_BARS
            && total_work.is_some_and(|work| work <= PROOF_WORK)
            && report.replay_code_version == replay::CAUSAL_REPLAY_VERSION;
        let semantic = if proof_ready {
            let pinned = pinned_dataset::load_pinned_dataset(
                &service.artifacts,
                &grid.dataset_id,
                &pinned_dataset::PinnedExpected {
                    instrument: &grid.instrument,
                    timeframe_ms: grid.timeframe_ms,
                    start_ms: grid.start_ms,
                    end_ms: grid.end_ms,
                },
            )?;
            let rerun = run_graph_grid_oos_temporal(
                &pinned.bars,
                &grid.execution,
                &grid.admission,
                &grid.frozen,
                &checked.oos.original_selected_holdout_hash,
                &checked.native_cases,
                &|| false,
            )?;
            if rerun != *report {
                return Err("GRAPH_GRID_OOS_TEMPORAL_SEMANTIC_MISMATCH".into());
            }
            true
        } else {
            false
        };
        return serde_json::to_value(DerivedExport {
            schema: "okx.research.graph-grid-oos-temporal-export/v1",
            view: "export",
            job_id,
            result_id: root_id,
            source_oos_cost_stress_artifact: checked.source_root_id.as_str(),
            source_oos_result_hash: checked.source_oos_result_hash.as_str(),
            selection_artifact: grid.selection_id.as_str(),
            dataset_artifact: grid.dataset_id.as_str(),
            frozen_selected_variant_id: report.frozen_selected_variant_id.as_str(),
            result_hash: report.result_hash.as_str(),
            total_rows: windows.len(),
            integrity: DerivedIntegrity {
                quality: if semantic {result::DerivedExportQuality::Partial} else {result::DerivedExportQuality::NotVerified},
                checksums_verified: true,
                source_manifest_verified: true,
                frozen_train_selection_verified: true,
                original_train_selection_lineage_verified: None,
                continuous_holdout_attribution_reconciled: true,
                selected_original_oos_semantic_reexecution_verified: semantic,
                full_original_grid_oos_semantic_reexecution_verified: false,
                semantic_reexecution_verified: semantic,
                semantic_reexecution_scope: "frozen_winner_continuous_oos_temporal_attribution_only",
                reason_code: (!semantic).then_some(result::DerivedExportReason::ReexecutionBudgetExceeded),
                historical_publication_verified: false,
                statistical_significance_verified: false,
            },
            side_effects: "none",
            trading_authority: false,
        }).map_err(|_| BAD.into());
    }
    if !matches!(view, ResearchResultView::Variants) {
        return Err("GRAPH_GRID_OOS_TEMPORAL_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |c| c.offset);
    if offset >= windows.len() {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let count = usize::from(limit)
        .min(MAX_WINDOWS)
        .min(windows.len() - offset);
    let rows = &windows[offset..offset + count];
    let next_cursor = if offset + count < windows.len() {
        Some(
            cursor::Cursor::new(job_id, root_id, root_id, view, offset + count, None)
                .encode(signing_key)?,
        )
    } else {
        None
    };
    let response = serde_json::to_value(result::ResultPage {
        view: "variants",
        metadata,
        rows,
        returned_rows: rows.len(),
        total_rows: windows.len(),
        next_cursor,
    })
    .map_err(|_| BAD)?;
    if serde_json::to_vec(&response).map_err(|_| BAD)?.len() > MAX_RESPONSE_BYTES {
        return Err("GRAPH_GRID_OOS_TEMPORAL_RESPONSE_LIMIT".into());
    }
    Ok(response)
}
