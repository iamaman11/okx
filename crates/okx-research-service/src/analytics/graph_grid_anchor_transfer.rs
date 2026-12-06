//! Source-only fixed-anchor comparison of SHA-bound Grid v2 OOS leaves.
//!
//! The first Grid's own immutable train selection is the only anchor choice.
//! Later grids retain their independent train selections as observations:
//! their OOS outcomes NEVER change the anchor. This owner reads immutable
//! manifests, selection reports and one verified leaf per period; no candle
//! page, market source, portfolio replay, selection or trading lane is used.
use super::*;
use okx_research::graph_grid_anchor_transfer::{
    GraphGridAnchorTransferMetrics, GraphGridAnchorTransferResult, GraphGridAnchorTransferSource,
    aggregate_graph_grid_anchor_transfer,
};

pub(super) const ROOT_SCHEMA: &str = "okx.research.graph-grid-anchor-transfer/v1";
pub(super) const SOURCE_SCHEMA: &str = "okx.research.graph-grid/v2";
const MAX_RESPONSE_BYTES: usize = 14_336;
const MAX_SOURCE_VARIANTS: u64 = 100;
const MAX_TOTAL_VARIANTS: u64 = 900;

fn invalid() -> String {
    "GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_INVALID".into()
}

#[derive(serde::Serialize, serde::Deserialize)]
enum AnchorTransferSchema {
    #[serde(rename = "okx.research.graph-grid-anchor-transfer/v1")]
    V1,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum AnchorTransferKind {
    #[serde(rename = "graph_grid_anchor_transfer")]
    Transfer,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AnchorRef {
    job_id: String,
    result_artifact: String,
    dataset_artifact: String,
    selection_artifact: String,
}

impl From<&GraphGridAnchorTransferSource> for AnchorRef {
    fn from(source: &GraphGridAnchorTransferSource) -> Self {
        Self {
            job_id: source.source_job_id.clone(),
            result_artifact: source.source_artifact.clone(),
            dataset_artifact: source.dataset_artifact.clone(),
            selection_artifact: source.selection_artifact.clone(),
        }
    }
}

impl AnchorRef {
    fn matches(&self, source: &GraphGridAnchorTransferSource) -> bool {
        !self.job_id.is_empty()
            && self.job_id == source.source_job_id
            && self.result_artifact == source.source_artifact
            && self.dataset_artifact == source.dataset_artifact
            && self.selection_artifact == source.selection_artifact
            && [
                &self.result_artifact,
                &self.dataset_artifact,
                &self.selection_artifact,
            ]
            .iter()
            .all(|id| ArtifactId::try_from(id.as_str()).is_ok())
    }

    fn result_ref(&self) -> CompareResultRef {
        CompareResultRef {
            job_id: self.job_id.clone(),
            result_id: self.result_artifact.clone(),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnchorTransferRoot {
    schema: AnchorTransferSchema,
    kind: AnchorTransferKind,
    producer: Option<crate::producer::Producer>,
    anchor: AnchorRef,
    targets: Vec<AnchorRef>,
    report: GraphGridAnchorTransferResult,
    fixed_anchor_choice_verified: bool,
    selection_uses_holdout: bool,
    oos_ranking_performed: bool,
    statistical_significance_verified: bool,
    trading_authority: bool,
}

impl AnchorTransferRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        const BAD: &str = "GRAPH_GRID_ANCHOR_TRANSFER_RESULT_INVALID";
        let report = &self.report;
        if !self.fixed_anchor_choice_verified
            || self.selection_uses_holdout
            || self.oos_ranking_performed
            || self.statistical_significance_verified
            || self.trading_authority
            || report.schema != ROOT_SCHEMA
            || report.evidence_scope
                != "fixed_earlier_train_winner_retrospective_later_oos_transfer"
            || !report.fixed_anchor_choice_verified
            || report.source_set_preregistration_verified
            || report.historical_publication_time_verified
            || report.statistical_independence_verified
            || report.statistical_significance_verified
            || report.selection_uses_holdout
            || report.oos_ranking_performed
            || report.portfolio_compounding_performed
            || report.trading_authority
            || report.replay_code_version.is_empty()
            || !(1..=8).contains(&report.targets.len())
            || self.targets.len() != report.targets.len()
            || report.target_period_count != report.targets.len()
            || report.period_count != report.targets.len() + 1
            || ArtifactId::try_from(report.result_hash.as_str()).is_err()
            || !self.anchor.matches(&report.anchor)
            || self
                .targets
                .iter()
                .zip(&report.targets)
                .any(|(r, t)| !r.matches(t))
        {
            return Err(BAD.into());
        }
        Ok(())
    }
}

struct VerifiedGrid {
    root: GraphGridManifest,
    selected: GraphGridTrainReport,
    input: GraphGridInputs,
    dataset: pinned_dataset::DatasetManifest,
    reference: CompareResultRef,
    selection_id: String,
}

impl AnalyticsService {
    fn verified_anchor_grid(&self, reference: &CompareResultRef) -> Result<VerifiedGrid, String> {
        let job = self.jobs.get(&reference.job_id)?;
        if job.state != jobs::State::Completed
            || job.artifact.as_deref() != Some(reference.result_id.as_str())
        {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_JOB_NOT_COMPLETED_OR_MISMATCH".into());
        }
        let root = result::read_graph_grid_manifest(&self.artifacts, &reference.result_id)?;
        result::require_grid_lineage(&self.artifacts, &job, &root)?;
        let count = root.total_rows as u64;
        if !(1..=MAX_SOURCE_VARIANTS).contains(&count) {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_LIMIT_EXCEEDED".into());
        }
        let selected = graph_grid_selection::verify_grid_train_selection(&self.artifacts, &root)?;
        let selection_id = root.selection_artifact.as_str().to_owned();
        let input: GraphGridInputs =
            result::read_bounded_evidence(&self.artifacts, &root.experiment_artifact)?;
        let dataset: pinned_dataset::DatasetManifest =
            result::read_bounded_evidence(&self.artifacts, &root.dataset_artifact)?;
        if input.dataset_artifact != root.dataset_artifact
            || dataset.dataset_hash != root.dataset_hash.as_str()
            || input.instrument != dataset.instrument
            || input.timeframe_ms != dataset.timeframe_ms
            || input.range.start_ms != dataset.start_ms
            || input.range.end_ms != dataset.end_ms
            || input.historical_publication_time_verified
            || input.trading_authority
        {
            return Err(invalid());
        }
        Ok(VerifiedGrid {
            root,
            selected,
            input,
            dataset,
            reference: reference.clone(),
            selection_id,
        })
    }

    fn verified_anchor_leaf(
        &self,
        grid: &VerifiedGrid,
        anchor_variant_id: &str,
        anchor_graph_hash: &str,
    ) -> Result<GraphGridAnchorTransferSource, String> {
        let candidates = &grid.selected.candidates;
        let rank_index = candidates
            .iter()
            .position(|row| row.variant_id == anchor_variant_id)
            .ok_or("GRAPH_GRID_ANCHOR_TRANSFER_CANDIDATE_MISSING")?;
        if candidates[rank_index].graph_hash.as_str() != anchor_graph_hash {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_ANCHOR_GRAPH_MISMATCH".into());
        }
        // Ranked selection order differs from the original Grid row order.
        // Lineage indexes the ORIGINAL row; map by the SHA-bound leaf identity,
        // never by the train rank to avoid silently evaluating another graph.
        let selected_leaf = candidates[rank_index].leaf_result.as_str();
        let index = grid
            .root
            .variant_artifacts
            .iter()
            .position(|id| id.as_str() == selected_leaf)
            .ok_or_else(invalid)?;
        let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
            &self.artifacts,
            &grid.root,
            index,
        )?;
        if lineage.variant_id != anchor_variant_id
            || lineage.graph_hash != anchor_graph_hash
            || candidates[rank_index].leaf_result.as_str() != lineage.leaf_id
        {
            return Err(invalid());
        }
        // A matching graph hash alone does not establish matching operator
        // semantics across periods. Require the exact retained revisions
        // before admitting a new comparison of historical OOS outcomes.
        lineage.experiment.require_graph_revisions()?;
        let oos = lineage.leaf.graph_oos.as_ref().ok_or_else(invalid)?;
        let metrics = &oos.holdout.summary;
        let pnl = metrics.pnl;
        let fees = metrics.fees;
        let trades = metrics.trades;
        if !pnl.is_finite() || !fees.is_finite() || fees < 0.0 || lineage.leaf.summary != *metrics {
            return Err(invalid());
        }
        let start = grid.dataset.start_ms;
        let end = grid.dataset.end_ms;
        let timeframe = grid.dataset.timeframe_ms;
        let total = grid.dataset.bar_count as u64;
        let split = total
            .checked_mul(7)
            .and_then(|v| v.checked_div(10))
            .ok_or_else(invalid)?;
        let oos_start = split
            .checked_mul(timeframe)
            .and_then(|delta| start.checked_add(delta))
            .ok_or_else(invalid)?;
        if timeframe == 0
            || end <= start
            || (end - start) / timeframe != total
            || !(end - start).is_multiple_of(timeframe)
            || oos.holdout_range.start_ms != oos_start
            || oos.holdout_range.end_ms != end
            || lineage.leaf.code_version != replay::CAUSAL_REPLAY_VERSION
        {
            return Err(invalid());
        }
        let local = grid.selected.selected.as_ref();
        let local_selected_variant_id = local.map(|selected| selected.variant_id.clone());
        let local_selected_graph_hash =
            local.map(|selected| selected.graph_hash.as_str().to_owned());
        Ok(GraphGridAnchorTransferSource {
            source_job_id: grid.reference.job_id.clone(),
            source_artifact: grid.reference.result_id.clone(),
            dataset_artifact: grid.root.dataset_artifact.as_str().to_owned(),
            selection_artifact: grid.selection_id.clone(),
            instrument: grid.dataset.instrument.clone(),
            timeframe_ms: timeframe,
            dataset_start_ms: start,
            dataset_end_ms: end,
            oos_start_ms: oos_start,
            oos_end_ms: end,
            holdout_bar_count: usize::try_from(total - split).map_err(|_| invalid())?,
            replay_code_version: lineage.leaf.code_version.clone(),
            anchor_variant_id: anchor_variant_id.to_owned(),
            anchor_graph_hash: anchor_graph_hash.to_owned(),
            baseline_execution_hash: okx_research::canonical_sha256(&grid.input.execution)
                .map_err(|_| invalid())?,
            local_selected_variant_id,
            local_selected_graph_hash,
            anchor_holdout: GraphGridAnchorTransferMetrics { pnl, fees, trades },
        })
    }

    fn verified_anchor_transfer_sources(
        &self,
        anchor: &CompareResultRef,
        targets: &[CompareResultRef],
    ) -> Result<GraphGridAnchorTransferResult, String> {
        if !(1..=8).contains(&targets.len()) {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_TARGET_COUNT_INVALID".into());
        }
        // Bounded immutable manifest work: at most 9 × 100 train rows.
        // Every root is verified before touching a single candidate leaf.
        let mut refs = Vec::with_capacity(targets.len() + 1);
        refs.push(anchor.clone());
        refs.extend_from_slice(targets);
        let mut grids = Vec::with_capacity(refs.len());
        let mut seen = std::collections::BTreeSet::new();
        let mut rows = 0u64;
        for reference in &refs {
            if !seen.insert((&reference.job_id, &reference.result_id)) {
                return Err("GRAPH_GRID_ANCHOR_TRANSFER_DUPLICATE_SOURCE".into());
            }
            let grid = self.verified_anchor_grid(reference)?;
            rows = rows
                .checked_add(grid.root.total_rows as u64)
                .ok_or("GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_LIMIT_EXCEEDED")?;
            if rows > MAX_TOTAL_VARIANTS {
                return Err("GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_LIMIT_EXCEEDED".into());
            }
            grids.push(grid);
        }
        let selected = grids[0]
            .selected
            .selected
            .as_ref()
            .ok_or("GRAPH_GRID_ANCHOR_TRANSFER_NO_TRAIN_WINNER")?;
        let anchor_variant_id = selected.variant_id.as_str();
        let anchor_graph_hash = selected.graph_hash.as_str();
        // The original training decision predates ALL target source windows.
        let anchor_end = grids[0].dataset.end_ms;
        let earliest_target = grids
            .iter()
            .skip(1)
            .map(|grid| grid.dataset.start_ms)
            .collect::<Vec<_>>();
        if earliest_target.iter().any(|start| *start < anchor_end) {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_TARGET_PRECEDES_ANCHOR".into());
        }
        let economics = &grids[0].dataset.economic_basis;
        if grids
            .iter()
            .skip(1)
            .any(|g| g.dataset.economic_basis != *economics)
        {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_ECONOMICS_MISMATCH".into());
        }
        let sources = grids
            .iter()
            .map(|grid| self.verified_anchor_leaf(grid, anchor_variant_id, anchor_graph_hash))
            .collect::<Result<Vec<_>, _>>()?;
        aggregate_graph_grid_anchor_transfer(sources)
    }

    pub(super) fn preflight_graph_grid_anchor_transfer(
        &self,
        anchor: &CompareResultRef,
        targets: &[CompareResultRef],
    ) -> Result<(), String> {
        self.verified_anchor_transfer_sources(anchor, targets)
            .map(|_| ())
    }

    pub(super) async fn execute_graph_grid_anchor_transfer(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::GraphGridAnchorTransfer {
            anchor, targets, ..
        } = request
        else {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_INVALID_REQUEST".into());
        };
        let service = self.clone();
        self.cpu
            .run(cancel, move |token| {
                if token.load(Ordering::Acquire) {
                    return Err("CANCELLED".into());
                }
                let report = service.verified_anchor_transfer_sources(&anchor, &targets)?;
                if token.load(Ordering::Acquire) {
                    return Err("CANCELLED".into());
                }
                let root = AnchorTransferRoot {
                    schema: AnchorTransferSchema::V1,
                    kind: AnchorTransferKind::Transfer,
                    producer: service.producer.clone(),
                    anchor: AnchorRef::from(&report.anchor),
                    targets: report.targets.iter().map(AnchorRef::from).collect(),
                    report,
                    fixed_anchor_choice_verified: true,
                    selection_uses_holdout: false,
                    oos_ranking_performed: false,
                    statistical_significance_verified: false,
                    trading_authority: false,
                };
                root.validate()?;
                service
                    .artifacts
                    .publish_evidence(&root)
                    .map(|pair| pair.0)
                    .map_err(|e| e.to_string())
            })
            .await
    }
}

#[derive(serde::Serialize)]
struct Metadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    result_hash: &'a str,
    anchor_variant_id: &'a str,
    anchor_graph_hash: &'a str,
    anchor_dataset_end_ms: u64,
    target_period_count: usize,
    period_count: usize,
    fixed_anchor_choice_verified: bool,
    source_set_preregistration_verified: bool,
    statistical_significance_verified: bool,
    trading_authority: bool,
    portfolio_compounding: &'static str,
}

#[derive(serde::Serialize)]
struct SummaryPage<'a> {
    view: &'static str,
    metadata: Metadata<'a>,
    anchor: &'a GraphGridAnchorTransferSource,
    target_summary:
        &'a okx_research::graph_grid_anchor_transfer::GraphGridAnchorTransferDistribution,
    local_selection_agreement_count: usize,
    local_selection_disagreement_count: usize,
    local_selection_missing_count: usize,
    total_rows: usize,
    returned_rows: usize,
    next_cursor: (),
}

#[derive(serde::Serialize)]
struct DerivedIntegrity {
    quality: result::DerivedExportQuality,
    root_checksum_verified: bool,
    source_manifest_verified: bool,
    train_selection_structure_verified: bool,
    fixed_anchor_choice_verified: bool,
    descriptive_aggregation_recomputed: bool,
    semantic_reexecution_verified: bool,
    source_set_preregistration_verified: bool,
    historical_publication_time_verified: bool,
    statistical_independence_verified: bool,
    statistical_significance_verified: bool,
    reason_code: Option<result::DerivedExportReason>,
}

#[derive(serde::Serialize)]
struct DerivedExport<'a> {
    schema: &'static str,
    view: &'static str,
    job_id: &'a str,
    result_id: &'a str,
    result_hash: &'a str,
    target_period_count: usize,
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
    root: &AnchorTransferRoot,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    const BAD: &str = "GRAPH_GRID_ANCHOR_TRANSFER_RESULT_INVALID";
    root.validate()?;
    let report = &root.report;
    let targets = &report.targets;
    let metadata = Metadata {
        job_id,
        artifact: root_id,
        expires_at_ms,
        result_hash: report.result_hash.as_str(),
        anchor_variant_id: report.anchor.anchor_variant_id.as_str(),
        anchor_graph_hash: report.anchor.anchor_graph_hash.as_str(),
        anchor_dataset_end_ms: report.anchor.dataset_end_ms,
        target_period_count: targets.len(),
        period_count: targets.len() + 1,
        fixed_anchor_choice_verified: true,
        source_set_preregistration_verified: false,
        statistical_significance_verified: false,
        trading_authority: false,
        portfolio_compounding: "not_performed",
    };
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        return serde_json::to_value(SummaryPage {
            view: "summary",
            metadata,
            anchor: &report.anchor,
            target_summary: &report.target_summary,
            local_selection_agreement_count: report.local_selection_agreement_count,
            local_selection_disagreement_count: report.local_selection_disagreement_count,
            local_selection_missing_count: report.local_selection_missing_count,
            total_rows: targets.len(),
            returned_rows: 0,
            next_cursor: (),
        })
        .map_err(|_| BAD.into());
    }
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let anchor_ref = root.anchor.result_ref();
        let target_refs = root
            .targets
            .iter()
            .map(AnchorRef::result_ref)
            .collect::<Vec<_>>();
        let current_version = report.replay_code_version == replay::CAUSAL_REPLAY_VERSION;
        let recomputed = if current_version {
            let fresh = service.verified_anchor_transfer_sources(&anchor_ref, &target_refs)?;
            if fresh != *report {
                return Err("GRAPH_GRID_ANCHOR_TRANSFER_AGGREGATION_MISMATCH".into());
            }
            true
        } else {
            // An archived report stays readable by its immutable root SHA,
            // but current-kernel structural/replay semantics are NOT silently
            // projected onto historical source bytes. This is a deliberately
            // weaker, honest proof than current-version reaggregation.
            for reference in std::iter::once(&anchor_ref).chain(target_refs.iter()) {
                let job = service.jobs.get(&reference.job_id)?;
                if job.state != jobs::State::Completed
                    || job.artifact.as_deref() != Some(reference.result_id.as_str())
                {
                    return Err("GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_MISMATCH".into());
                }
                let source =
                    result::read_graph_grid_manifest(&service.artifacts, &reference.result_id)?;
                result::require_grid_lineage(&service.artifacts, &job, &source)?;
            }
            false
        };
        return serde_json::to_value(DerivedExport {
            schema: "okx.research.graph-grid-anchor-transfer-export/v1",
            view: "export",
            job_id,
            result_id: root_id,
            result_hash: report.result_hash.as_str(),
            target_period_count: targets.len(),
            integrity: DerivedIntegrity {
                quality: if recomputed {
                    result::DerivedExportQuality::Partial
                } else {
                    result::DerivedExportQuality::NotVerified
                },
                root_checksum_verified: true,
                source_manifest_verified: recomputed,
                train_selection_structure_verified: recomputed,
                fixed_anchor_choice_verified: recomputed,
                descriptive_aggregation_recomputed: recomputed,
                semantic_reexecution_verified: false,
                source_set_preregistration_verified: false,
                historical_publication_time_verified: false,
                statistical_independence_verified: false,
                statistical_significance_verified: false,
                reason_code: (!recomputed)
                    .then_some(result::DerivedExportReason::ReplayVersionUnsupported),
            },
            side_effects: "none",
            trading_authority: false,
        })
        .map_err(|_| BAD.into());
    }
    if !matches!(view, ResearchResultView::Variants) {
        return Err("GRAPH_GRID_ANCHOR_TRANSFER_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |token| token.offset);
    if offset >= targets.len() {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let count = usize::from(limit).min(2).min(targets.len() - offset);
    let rows = &targets[offset..offset + count];
    let next_cursor = if offset + count < targets.len() {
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
        returned_rows: count,
        total_rows: targets.len(),
        next_cursor,
    })
    .map_err(|_| BAD)?;
    if serde_json::to_vec(&response).map_err(|_| BAD)?.len() > MAX_RESPONSE_BYTES {
        return Err("GRAPH_GRID_ANCHOR_TRANSFER_RESPONSE_TOO_LARGE".into());
    }
    Ok(response)
}
