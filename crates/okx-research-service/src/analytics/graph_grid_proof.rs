//! Durable, full original-roster verification using the existing Research job
//! gate and the same native train/leaf verifiers as bounded synchronous export.
use super::graph_grid_deep_proof::GridSemanticProof;
use super::graph_grid_selection::TrainSelectionSemanticProof;
use super::result_reexecution::ReplayProofBudget;
use super::*;
use okx_research::graph_grid::preflight_graph_grid;

pub(super) const ROOT_SCHEMA: &str = "okx.research.graph-grid-proof/v1";
const BAD: &str = "GRAPH_GRID_PROOF_RESULT_INVALID";

#[derive(serde::Serialize, serde::Deserialize)]
enum ProofSchema {
    #[serde(rename = "okx.research.graph-grid-proof/v1")]
    V1,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum ProofKind {
    #[serde(rename = "graph_grid_proof")]
    Proof,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProofRoot {
    schema: ProofSchema,
    kind: ProofKind,
    producer: Option<crate::producer::Producer>,
    source_job_id: String,
    source_grid_artifact: ArtifactId,
    grid_input_artifact: ArtifactId,
    dataset_artifact: ArtifactId,
    selection_artifact: ArtifactId,
    variants_verified: usize,
    replay_code_version: String,
    train_selection_verified: bool,
    semantic_reexecution_verified: bool,
    historical_publication_verified: bool,
    statistical_significance_verified: bool,
    trading_authority: bool,
}

impl ProofRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.source_job_id.len() != 64
            || !self
                .source_job_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !(1..=GRAPH_GRID_MAX_VARIANTS).contains(&self.variants_verified)
            || self.replay_code_version.is_empty()
            || !self.train_selection_verified
            || !self.semantic_reexecution_verified
            || self.historical_publication_verified
            || self.statistical_significance_verified
            || self.trading_authority
        {
            return Err(BAD.into());
        }
        Ok(())
    }

    fn verify_source(&self, store: &ResearchArtifactStore) -> Result<(), String> {
        let root = result::read_graph_grid_manifest(store, self.source_grid_artifact.as_str())?;
        if self.grid_input_artifact != root.experiment_artifact
            || self.dataset_artifact != root.dataset_artifact
            || self.selection_artifact != root.selection_artifact
            || self.variants_verified != root.total_rows
        {
            return Err(BAD.into());
        }
        Ok(())
    }
}

fn proof_budget(
    root: &GraphGridManifest,
    input: &GraphGridInputs,
) -> Result<ReplayProofBudget, String> {
    let bars = input
        .range
        .end_ms
        .checked_sub(input.range.start_ms)
        .filter(|n| *n > 0 && input.timeframe_ms > 0 && *n % input.timeframe_ms == 0)
        .map(|n| n / input.timeframe_ms)
        .filter(|n| *n <= okx_research::graph_grid::MAX_GRAPH_GRID_RESULT_BAR_VARIANTS)
        .ok_or("GRAPH_GRID_PROOF_RANGE_INVALID")?;
    let admission = preflight_graph_grid(&input.graph_signal, &input.variants, bars)?;
    if root.total_rows != input.variants.len()
        || root.declared_graph_cells != admission.declared_cells()
        || input.dataset_artifact != root.dataset_artifact
        || input.dataset_hash != root.dataset_hash.as_str()
        || input.historical_publication_time_verified
        || input.trading_authority
    {
        return Err("GRAPH_GRID_PROOF_SOURCE_MISMATCH".into());
    }
    // Same aggregate grid admission, with the established fourfold deep-proof
    // accounting for train, OOS windows and independent audit.
    let work = admission
        .declared_work_units()
        .checked_mul(4)
        .ok_or("GRAPH_GRID_PROOF_WORK_LIMIT")?;
    Ok(ReplayProofBudget {
        max_bars: bars,
        max_work_units: work.max(
            bars.checked_mul(root.total_rows as u64)
                .ok_or("GRAPH_GRID_PROOF_WORK_LIMIT")?,
        ),
    })
}

impl AnalyticsService {
    pub(super) fn preflight_graph_grid_proof(
        &self,
        source: &CompareResultRef,
    ) -> Result<(GraphGridManifest, ReplayProofBudget), String> {
        let job = self.jobs.get(&source.job_id)?;
        if job.state != jobs::State::Completed
            || job.artifact.as_deref() != Some(source.result_id.as_str())
        {
            return Err("GRAPH_GRID_PROOF_SOURCE_NOT_COMPLETED_OR_MISMATCH".into());
        }
        if job
            .expires_at_ms
            .is_some_and(|expiry| expiry <= jiff::Timestamp::now().as_millisecond().max(0) as u64)
        {
            return Err("RESULT_EXPIRED".into());
        }
        let root = result::read_graph_grid_manifest(&self.artifacts, &source.result_id)?;
        result::require_grid_lineage(&self.artifacts, &job, &root)?;
        let input: GraphGridInputs =
            result::read_bounded_evidence(&self.artifacts, &root.experiment_artifact)?;
        graph_grid_lineage::reject_incompatible_grid_revisions(&self.artifacts, &root)?;
        let budget = proof_budget(&root, &input)?;
        Ok((root, budget))
    }

    pub(super) async fn execute_graph_grid_proof(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        let ResearchRequest::GraphGridProof { source, .. } = request else {
            return Err("INVALID_RESEARCH_REQUEST".into());
        };
        let service = self.clone();
        self.cpu
            .run(cancel, move |token| {
                let cancelled = || token.load(Ordering::Acquire);
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let (root, budget) = service.preflight_graph_grid_proof(&source)?;
                let train = graph_grid_selection::verify_grid_train_selection_with_budget(
                    &service.artifacts,
                    &root,
                    budget,
                    &cancelled,
                )?;
                match train {
                    TrainSelectionSemanticProof::Verified => {}
                    TrainSelectionSemanticProof::NotPerformed(reason) => return Err(reason.into()),
                }
                let variants_verified =
                    match graph_grid_deep_proof::verify_grid_semantics_with_budget(
                        &service.artifacts,
                        &root,
                        train,
                        budget,
                        GRAPH_GRID_MAX_VARIANTS,
                        &cancelled,
                    )? {
                        GridSemanticProof::Verified {
                            variants_reexecuted,
                        } if variants_reexecuted == root.total_rows => variants_reexecuted,
                        GridSemanticProof::Verified { .. } => return Err(BAD.into()),
                        GridSemanticProof::NotPerformed(reason) => return Err(reason.into()),
                    };
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let receipt = ProofRoot {
                    schema: ProofSchema::V1,
                    kind: ProofKind::Proof,
                    producer: service.producer.clone(),
                    source_job_id: source.job_id,
                    source_grid_artifact: ArtifactId::try_from(source.result_id.as_str())
                        .map_err(|_| BAD)?,
                    grid_input_artifact: root.experiment_artifact,
                    dataset_artifact: root.dataset_artifact,
                    selection_artifact: root.selection_artifact,
                    variants_verified,
                    replay_code_version: replay::CAUSAL_REPLAY_VERSION.into(),
                    train_selection_verified: true,
                    semantic_reexecution_verified: true,
                    historical_publication_verified: false,
                    statistical_significance_verified: false,
                    trading_authority: false,
                };
                receipt.validate()?;
                service
                    .artifacts
                    .publish_evidence(&receipt)
                    .map(|pair| pair.0)
                    .map_err(|e| e.to_string())
            })
            .await
    }
}

#[derive(serde::Serialize)]
struct ProofProjection<'a> {
    schema: &'static str,
    view: ResearchResultView,
    job_id: &'a str,
    result_id: &'a str,
    source_job_id: &'a str,
    source_grid_artifact: &'a ArtifactId,
    grid_input_artifact: &'a ArtifactId,
    dataset_artifact: &'a ArtifactId,
    selection_artifact: &'a ArtifactId,
    variants_verified: usize,
    replay_code_version: &'a str,
    train_selection_verified: bool,
    semantic_reexecution_verified: bool,
    reexecuted_during_read: bool,
    evidence_scope: &'static str,
    historical_publication_verified: bool,
    statistical_significance_verified: bool,
    trading_authority: bool,
    side_effects: &'static str,
}

pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    result_id: &str,
    root: &ProofRoot,
    view: ResearchResultView,
) -> Result<Value, String> {
    if !matches!(
        view,
        ResearchResultView::Summary | ResearchResultView::Export
    ) {
        return Err("INVALID_RESULT_VIEW".into());
    }
    root.validate()?;
    // The catalog selected the exact receipt SHA. Readback checks its source
    // root and counts, not a second synchronous semantic replay. The source
    // remains reachable through source_grid_artifact in the retention graph.
    root.verify_source(store)?;
    serde_json::to_value(ProofProjection {
        schema: ROOT_SCHEMA,
        view,
        job_id,
        result_id,
        source_job_id: &root.source_job_id,
        source_grid_artifact: &root.source_grid_artifact,
        grid_input_artifact: &root.grid_input_artifact,
        dataset_artifact: &root.dataset_artifact,
        selection_artifact: &root.selection_artifact,
        variants_verified: root.variants_verified,
        replay_code_version: &root.replay_code_version,
        train_selection_verified: true,
        semantic_reexecution_verified: true,
        reexecuted_during_read: false,
        evidence_scope: "completed_native_full_grid_reexecution_receipt",
        historical_publication_verified: false,
        statistical_significance_verified: false,
        trading_authority: false,
        side_effects: "none",
    })
    .map_err(|_| BAD.into())
}
