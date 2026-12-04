//! Immutable researcher annotations. The existing catalog owns only the head;
//! result artifacts and their scientific evidence are never changed.
use super::{
    AnalyticsService,
    contracts::{ExperimentInputs, GraphGridInputs, GraphGridManifest},
    graph_grid_lineage::verify_graph_grid_variant_lineage,
    graph_grid_selection::verify_grid_train_selection,
    jobs, pinned_dataset,
    result::{
        ResultBody, read_bounded_evidence, read_result_document, require_replay_input_lineage,
        verify_replay_with_input,
    },
};
use okx_research::ArtifactId;
use okx_research_protocol::analytics::{ResearchDecisionStatus, ResearchRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;

const MAX_REVISIONS: u64 = 256;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum DecisionSchema {
    #[serde(rename = "okx.research.decision/v1")]
    Replay,
    #[serde(rename = "okx.research.decision/v2")]
    ManualGraph,
    #[serde(rename = "okx.research.decision/v3")]
    TrainSelectedGraph,
}

fn decision_address(id: &str) -> Result<ArtifactId, String> {
    ArtifactId::try_from(id).map_err(|_| "DECISION_PROVENANCE_MISMATCH".into())
}

/// The selected candidate is a leaf of the immutable GraphGrid job root.
/// Manual annotations remain distinct from an explicit immutable train-only
/// selection. Neither constitutes statistical significance or trading authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum GraphVariantSelectionBasis {
    ManualPostOosAnnotation,
    TrainOnlyDeterministicSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphVariantDecision {
    variant_id: String,
    graph_hash: ArtifactId,
    leaf_result: ArtifactId,
    selection_basis: GraphVariantSelectionBasis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selection_artifact: Option<ArtifactId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    schema: DecisionSchema,
    job_id: String,
    result_artifact: ArtifactId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    graph_variant: Option<GraphVariantDecision>,
    experiment_artifact: ArtifactId,
    previous_decision_artifact: Option<ArtifactId>,
    revision: u64,
    created_ms: u64,
    name: String,
    hypothesis: String,
    status: ResearchDecisionStatus,
    reason: String,
}

#[derive(Serialize)]
#[serde(untagged)]
enum DecisionInputs {
    Replay(Box<ExperimentInputs>),
    GraphGrid(Box<GraphGridInputs>),
}

struct DecisionEvidence {
    experiment: ArtifactId,
    inputs: DecisionInputs,
    graph_grid: Option<Box<GraphGridManifest>>,
}

#[derive(Serialize)]
struct DecisionResponse<'a> {
    decision_id: &'a str,
    decision: &'a Decision,
    #[serde(skip_serializing_if = "Option::is_none")]
    experiment: Option<&'a DecisionInputs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    experiment_body_omitted: Option<&'static str>,
    side_effects: &'static str,
    trading_authority: bool,
}

impl DecisionResponse<'_> {
    fn bounded_json(mut self) -> Result<Value, String> {
        if serde_json::to_vec(&self).map_err(|e| e.to_string())?.len() > 10240 {
            self.experiment = None;
            self.experiment_body_omitted =
                Some("RESPONSE_BUDGET_USE_IMMUTABLE_EXPERIMENT_REFERENCE");
        }
        let bytes = serde_json::to_vec(&self).map_err(|e| e.to_string())?;
        if bytes.len() > 10240 {
            return Err("DECISION_RESPONSE_LIMIT".into());
        }
        serde_json::to_value(self).map_err(|e| e.to_string())
    }
}

impl AnalyticsService {
    pub(super) fn research_decision(&self, request: ResearchRequest) -> Result<Value, String> {
        // Keep this boundary independently safe for direct callers as well as
        // the public dispatcher. Metadata uses the existing bounded artifact I/O executor, never submit/source/trade.
        if !request.valid() {
            return Err("INVALID_RESEARCH_REQUEST".into());
        }
        match request {
            ResearchRequest::RecordDecision {
                job_id,
                result_id,
                expected_decision_id,
                selection_artifact,
                name,
                hypothesis,
                status,
                reason,
            } => {
                let job = self.jobs.get(&job_id)?;
                jobs::Jobs::require_decision_result(&job)?;
                let root_id = job.artifact.as_deref().ok_or("RESULT_NOT_READY")?;
                let evidence = self.decision_provenance(&job)?;
                let selected = if let Some(root) = evidence.graph_grid.as_ref() {
                    // A GraphGrid decision selects one immutable candidate,
                    // but the SQL CAS always pins the owning ROOT job. No
                    // caller-supplied leaf may replace the root artifact.
                    let variants = &root.variant_artifacts;
                    let index = variants
                        .iter()
                        .position(|candidate| candidate.as_str() == result_id.as_str())
                        .ok_or("DECISION_RESULT_MISMATCH")?;
                    let lineage = verify_graph_grid_variant_lineage(&self.artifacts, root, index)?;
                    if lineage.leaf_id != result_id {
                        return Err("DECISION_GRAPH_VARIANT_MISMATCH".into());
                    }
                    if let Some(proof_id) = selection_artifact.as_deref() {
                        if root.selection_artifact.as_str() != proof_id {
                            return Err("DECISION_TRAIN_SELECTION_MISMATCH".into());
                        }
                        let proof = verify_grid_train_selection(&self.artifacts, root)?;
                        if proof.selected.as_ref().is_none_or(|selected| {
                            selected.leaf_result.as_str() != result_id
                                || selected.variant_id != lineage.variant_id
                                || selected.graph_hash.as_str() != lineage.graph_hash
                        }) {
                            return Err("DECISION_TRAIN_SELECTION_MISMATCH".into());
                        }
                    }
                    Some(GraphVariantDecision {
                        variant_id: lineage.variant_id,
                        graph_hash: decision_address(&lineage.graph_hash)?,
                        leaf_result: decision_address(&lineage.leaf_id)?,
                        selection_basis: if selection_artifact.is_some() {
                            GraphVariantSelectionBasis::TrainOnlyDeterministicSelection
                        } else {
                            GraphVariantSelectionBasis::ManualPostOosAnnotation
                        },
                        selection_artifact: selection_artifact
                            .as_deref()
                            .map(decision_address)
                            .transpose()?,
                    })
                } else {
                    if root_id != result_id || selection_artifact.is_some() {
                        return Err("DECISION_RESULT_MISMATCH".into());
                    }
                    None
                };
                let current = job
                    .decision_artifact
                    .as_deref()
                    .map(|head| self.read_decision(head, &job, &evidence))
                    .transpose()?;
                let same_payload = |value: &Decision| {
                    value.name == name
                        && value.hypothesis == hypothesis
                        && value.status == status
                        && value.reason == reason
                        && value.graph_variant == selected
                };
                let proposed = if current.as_ref().is_some_and(&same_payload) {
                    // Retry after a lost reply preserves server time and ID.
                    job.decision_artifact.clone().expect("current head")
                } else {
                    if expected_decision_id != job.decision_artifact {
                        return Err("DECISION_REVISION_CONFLICT".into());
                    }
                    let revision = current.as_ref().map_or(1, |value| value.revision + 1);
                    if revision > MAX_REVISIONS {
                        return Err("DECISION_REVISION_LIMIT:256".into());
                    }
                    let record = Decision {
                        schema: match selected.as_ref() {
                            Some(value) if value.selection_artifact.is_some() => {
                                DecisionSchema::TrainSelectedGraph
                            }
                            Some(_) => DecisionSchema::ManualGraph,
                            None => DecisionSchema::Replay,
                        },
                        job_id: job_id.clone(),
                        result_artifact: decision_address(root_id)?,
                        graph_variant: selected.clone(),
                        experiment_artifact: evidence.experiment.clone(),
                        previous_decision_artifact: job
                            .decision_artifact
                            .as_deref()
                            .map(decision_address)
                            .transpose()?,
                        revision,
                        created_ms: jiff::Timestamp::now().as_millisecond().max(0) as u64,
                        name: name.clone(),
                        hypothesis: hypothesis.clone(),
                        status,
                        reason: reason.clone(),
                    };
                    self.artifacts
                        .publish_evidence(&record)
                        .map(|(id, _)| id)
                        .map_err(|e| e.to_string())?
                };
                let decision_id = match self.jobs.commit_decision(
                    &job_id,
                    root_id,
                    job.decision_artifact.as_deref(),
                    &proposed,
                ) {
                    Ok(()) => proposed,
                    Err(error) if error == "DECISION_REVISION_CONFLICT" => {
                        // Concurrent identical submissions converge without doing
                        // any disk I/O while the SQL owner is locked.
                        let latest = self.jobs.get(&job_id)?;
                        jobs::Jobs::require_decision_result(&latest)?;
                        let id = latest
                            .decision_artifact
                            .as_deref()
                            .ok_or("DECISION_REVISION_CONFLICT")?;
                        self.require_same_decision_source(&job, &latest)?;
                        let record = self.read_decision(id, &latest, &evidence)?;
                        if !same_payload(&record) {
                            return Err(error);
                        }
                        id.to_owned()
                    }
                    Err(error) => return Err(error),
                };
                let latest = self.jobs.get(&job_id)?;
                jobs::Jobs::require_decision_result(&latest)?;
                self.require_same_decision_source(&job, &latest)?;
                self.decision_response(&latest, Some(&decision_id), &evidence)
            }
            ResearchRequest::Decision {
                job_id,
                decision_id,
            } => {
                let job = self.jobs.get(&job_id)?;
                jobs::Jobs::require_decision_result(&job)?;
                let evidence = self.decision_provenance(&job)?;
                self.decision_response(&job, decision_id.as_deref(), &evidence)
            }
            _ => Err("INVALID_RESEARCH_REQUEST".into()),
        }
    }

    fn require_same_decision_source(
        &self,
        before: &jobs::Job,
        after: &jobs::Job,
    ) -> Result<(), String> {
        if before.id != after.id
            || before.artifact != after.artifact
            || before.named_lineage != after.named_lineage
        {
            return Err("DECISION_PROVENANCE_MISMATCH".into());
        }
        Ok(())
    }

    fn decision_response(
        &self,
        job: &jobs::Job,
        target: Option<&str>,
        evidence: &DecisionEvidence,
    ) -> Result<Value, String> {
        let head = job
            .decision_artifact
            .as_deref()
            .ok_or("DECISION_NOT_FOUND")?;
        let target = target.unwrap_or(head);
        let mut next = Some(head.to_owned());
        let mut expected_revision = None;
        for _ in 0..MAX_REVISIONS {
            let Some(id) = next else {
                break;
            };
            let record = self.read_decision(&id, job, evidence)?;
            if expected_revision.is_some_and(|expected| record.revision != expected) {
                return Err("DECISION_CHAIN_INVALID".into());
            }
            if id == target {
                return DecisionResponse {
                    decision_id: &id,
                    decision: &record,
                    experiment: Some(&evidence.inputs),
                    experiment_body_omitted: None,
                    side_effects: "research_metadata_only",
                    trading_authority: false,
                }
                .bounded_json();
            }
            expected_revision = record.revision.checked_sub(1);
            next = record
                .previous_decision_artifact
                .map(|id| id.as_str().to_owned());
        }
        Err("DECISION_NOT_FOUND".into())
    }

    fn decision_provenance(&self, job: &jobs::Job) -> Result<DecisionEvidence, String> {
        let artifact = job.artifact.as_deref().ok_or("RESULT_NOT_READY")?;
        let body = read_result_document(&self.artifacts, artifact).map_err(|error| {
            if matches!(
                error.as_str(),
                "RESULT_MANIFEST_INVALID" | "RESULT_KIND_UNSUPPORTED"
            ) {
                "DECISION_PROVENANCE_UNAVAILABLE".into()
            } else {
                error
            }
        })?;
        match body {
            ResultBody::Replay(replay) => {
                let experiment = replay
                    .experiment_artifact
                    .as_ref()
                    .ok_or("DECISION_PROVENANCE_UNAVAILABLE")?;
                let inputs: ExperimentInputs = read_bounded_evidence(&self.artifacts, experiment)?;
                require_replay_input_lineage(job, &replay, &inputs)?;
                verify_replay_with_input(&self.artifacts, &replay, Some(&inputs))?;
                Ok(DecisionEvidence {
                    experiment: experiment.clone(),
                    inputs: DecisionInputs::Replay(Box::new(inputs)),
                    graph_grid: None,
                })
            }
            ResultBody::GraphGrid(manifest) => {
                let experiment = manifest.experiment_artifact.clone();
                let inputs: GraphGridInputs = read_bounded_evidence(&self.artifacts, &experiment)?;
                if inputs.trading_authority
                    || inputs.historical_publication_time_verified
                    || manifest.dataset_artifact != inputs.dataset_artifact
                    || manifest.dataset_hash.as_str() != inputs.dataset_hash
                {
                    return Err("DECISION_PROVENANCE_MISMATCH".into());
                }
                if let Some(lineage) = &job.named_lineage {
                    if lineage.kind != jobs::NamedHistoricalKind::GraphGrid {
                        return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                    }
                    lineage.verify(
                        inputs
                            .named_grid_recipe
                            .as_ref()
                            .ok_or("NAMED_HISTORICAL_LINEAGE_MISSING")?,
                    )?;
                }
                let expected = pinned_dataset::PinnedExpected {
                    instrument: &inputs.instrument,
                    timeframe_ms: inputs.timeframe_ms,
                    start_ms: inputs.range.start_ms,
                    end_ms: inputs.range.end_ms,
                };
                let metadata = pinned_dataset::verify_pinned_dataset(
                    &self.artifacts,
                    inputs.dataset_artifact.as_str(),
                    &expected,
                )?;
                if metadata.dataset_hash != inputs.dataset_hash {
                    return Err("DECISION_PROVENANCE_MISMATCH".into());
                }
                Ok(DecisionEvidence {
                    experiment,
                    inputs: DecisionInputs::GraphGrid(Box::new(inputs)),
                    graph_grid: Some(manifest),
                })
            }
            _ => Err("DECISION_PROVENANCE_UNAVAILABLE".into()),
        }
    }

    fn read_decision(
        &self,
        id: &str,
        job: &jobs::Job,
        evidence: &DecisionEvidence,
    ) -> Result<Decision, String> {
        let address = ArtifactId::try_from(id).map_err(|_| "ARTIFACT_CORRUPT")?;
        let record: Decision = read_bounded_evidence(&self.artifacts, &address)?;
        // Reuse the public annotation limits on immutable readback, not a
        // second set of validation constants in the artifact reader.
        let annotation = ResearchRequest::RecordDecision {
            job_id: record.job_id.clone(),
            result_id: record
                .graph_variant
                .as_ref()
                .map_or_else(
                    || record.result_artifact.as_str(),
                    |v| v.leaf_result.as_str(),
                )
                .to_owned(),
            expected_decision_id: record
                .previous_decision_artifact
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            selection_artifact: record
                .graph_variant
                .as_ref()
                .and_then(|v| v.selection_artifact.as_ref())
                .map(|id| id.as_str().to_owned()),
            name: record.name.clone(),
            hypothesis: record.hypothesis.clone(),
            status: record.status,
            reason: record.reason.clone(),
        };
        if !annotation.valid()
            || record.job_id != job.id
            || Some(record.result_artifact.as_str()) != job.artifact.as_deref()
            || record.experiment_artifact != evidence.experiment
            || record.revision == 0
            || record.revision > MAX_REVISIONS
            || (record.revision == 1) != record.previous_decision_artifact.is_none()
        {
            return Err("DECISION_PROVENANCE_MISMATCH".into());
        }
        if let Some(root) = evidence.graph_grid.as_ref() {
            let selected = record
                .graph_variant
                .as_ref()
                .filter(|selected| {
                    if selected.selection_artifact.is_some() {
                        record.schema == DecisionSchema::TrainSelectedGraph
                    } else {
                        record.schema == DecisionSchema::ManualGraph
                    }
                })
                .ok_or("DECISION_GRAPH_VARIANT_MISMATCH")?;
            let variants = &root.variant_artifacts;
            let index = variants
                .iter()
                .position(|candidate| candidate.as_str() == selected.leaf_result.as_str())
                .ok_or("DECISION_GRAPH_VARIANT_MISMATCH")?;
            let lineage = verify_graph_grid_variant_lineage(&self.artifacts, root, index)?;
            let selection_valid = match (
                &selected.selection_basis,
                selected.selection_artifact.as_ref().map(ArtifactId::as_str),
            ) {
                (GraphVariantSelectionBasis::ManualPostOosAnnotation, None) => true,
                (GraphVariantSelectionBasis::TrainOnlyDeterministicSelection, Some(proof_id)) => {
                    if root.selection_artifact.as_str() != proof_id {
                        false
                    } else {
                        let proof = verify_grid_train_selection(&self.artifacts, root)?;
                        proof.selected.as_ref().is_some_and(|winner| {
                            winner.leaf_result == selected.leaf_result
                                && winner.variant_id == selected.variant_id
                                && winner.graph_hash == selected.graph_hash
                        })
                    }
                }
                _ => false,
            };
            if selected.variant_id != lineage.variant_id
                || selected.graph_hash.as_str() != lineage.graph_hash
                || selected.leaf_result.as_str() != lineage.leaf_id
                || !selection_valid
            {
                return Err("DECISION_GRAPH_VARIANT_MISMATCH".into());
            }
        } else if record.schema != DecisionSchema::Replay || record.graph_variant.is_some() {
            return Err("DECISION_PROVENANCE_MISMATCH".into());
        }
        Ok(record)
    }
}

#[cfg(test)]
#[path = "tests/decision.rs"]
mod tests;
