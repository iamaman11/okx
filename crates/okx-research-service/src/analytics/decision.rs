//! Immutable researcher annotations. The existing catalog owns only the head;
//! result artifacts and their scientific evidence are never changed.
use super::{
    AnalyticsService,
    graph_grid_lineage::verify_graph_grid_variant_lineage,
    graph_grid_selection::verify_grid_train_selection,
    jobs,
    result::{read_verified_result, verify_export_integrity},
};
use okx_research_protocol::analytics::{ResearchDecisionStatus, ResearchRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const MAX_REVISIONS: u64 = 256;
const DECISION_V1: &str = "okx.research.decision/v1";
const DECISION_V2: &str = "okx.research.decision/v2";
const DECISION_V3: &str = "okx.research.decision/v3";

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
    graph_hash: String,
    leaf_result: String,
    selection_basis: GraphVariantSelectionBasis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selection_artifact: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    schema: String,
    job_id: String,
    result_artifact: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    graph_variant: Option<GraphVariantDecision>,
    experiment_artifact: String,
    previous_decision_artifact: Option<String>,
    revision: u64,
    created_ms: u64,
    name: String,
    hypothesis: String,
    status: ResearchDecisionStatus,
    reason: String,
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
                let root: Value = read_verified_result(&self.artifacts, root_id)?;
                super::result::require_named_lineage(&self.artifacts, &job, &root)?;
                let selected = if root["kind"] == "graph_grid" {
                    // A GraphGrid decision selects one immutable candidate,
                    // but the SQL CAS always pins the owning ROOT job. No
                    // caller-supplied leaf may replace the root artifact.
                    let variants = root["variant_artifacts"]
                        .as_array()
                        .ok_or("DECISION_GRAPH_GRID_INVALID")?;
                    let index = variants
                        .iter()
                        .position(|candidate| candidate.as_str() == Some(result_id.as_str()))
                        .ok_or("DECISION_RESULT_MISMATCH")?;
                    let lineage = verify_graph_grid_variant_lineage(&self.artifacts, &root, index)?;
                    if lineage.leaf_id != result_id {
                        return Err("DECISION_GRAPH_VARIANT_MISMATCH".into());
                    }
                    if let Some(proof_id) = selection_artifact.as_deref() {
                        if root["schema"] != "okx.research.graph-grid/v2"
                            || root["selection_artifact"] != proof_id
                        {
                            return Err("DECISION_TRAIN_SELECTION_MISMATCH".into());
                        }
                        let proof = verify_grid_train_selection(&self.artifacts, &root)?;
                        if proof["selected"]["leaf_result"] != result_id
                            || proof["selected"]["variant_id"] != lineage.variant_id
                            || proof["selected"]["graph_hash"] != lineage.graph_hash
                        {
                            return Err("DECISION_TRAIN_SELECTION_MISMATCH".into());
                        }
                    }
                    Some(GraphVariantDecision {
                        variant_id: lineage.variant_id,
                        graph_hash: lineage.graph_hash,
                        leaf_result: lineage.leaf_id,
                        selection_basis: if selection_artifact.is_some() {
                            GraphVariantSelectionBasis::TrainOnlyDeterministicSelection
                        } else {
                            GraphVariantSelectionBasis::ManualPostOosAnnotation
                        },
                        selection_artifact: selection_artifact.clone(),
                    })
                } else {
                    if root_id != result_id || selection_artifact.is_some() {
                        return Err("DECISION_RESULT_MISMATCH".into());
                    }
                    None
                };
                let experiment = self.decision_provenance(&job)?;
                let current = job
                    .decision_artifact
                    .as_deref()
                    .map(|head| self.read_decision(head, &job, &experiment))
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
                        schema: (match selected.as_ref() {
                            Some(value) if value.selection_artifact.is_some() => DECISION_V3,
                            Some(_) => DECISION_V2,
                            None => DECISION_V1,
                        })
                        .into(),
                        job_id: job_id.clone(),
                        result_artifact: root_id.to_owned(),
                        graph_variant: selected.clone(),
                        experiment_artifact: experiment.clone(),
                        previous_decision_artifact: job.decision_artifact.clone(),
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
                        let record = self.read_decision(id, &latest, &experiment)?;
                        if !same_payload(&record) {
                            return Err(error);
                        }
                        id.to_owned()
                    }
                    Err(error) => return Err(error),
                };
                self.research_decision(ResearchRequest::Decision {
                    job_id,
                    decision_id: Some(decision_id),
                })
            }
            ResearchRequest::Decision {
                job_id,
                decision_id,
            } => {
                let job = self.jobs.get(&job_id)?;
                jobs::Jobs::require_decision_result(&job)?;
                let experiment = self.decision_provenance(&job)?;
                let head = job
                    .decision_artifact
                    .as_deref()
                    .ok_or("DECISION_NOT_FOUND")?;
                let target = decision_id.as_deref().unwrap_or(head);
                let mut next = Some(head.to_owned());
                let mut expected_revision = None;
                for _ in 0..MAX_REVISIONS {
                    let Some(id) = next else {
                        break;
                    };
                    let record = self.read_decision(&id, &job, &experiment)?;
                    if expected_revision.is_some_and(|expected| record.revision != expected) {
                        return Err("DECISION_CHAIN_INVALID".into());
                    }
                    if id == target {
                        let inputs: Value = read_verified_result(&self.artifacts, &experiment)?;
                        let mut response = json!({"decision_id":id,"decision":record,"experiment":inputs,"side_effects":"research_metadata_only","trading_authority":false});
                        if serde_json::to_vec(&response)
                            .map_err(|e| e.to_string())?
                            .len()
                            > 10240
                        {
                            response
                                .as_object_mut()
                                .expect("response object")
                                .remove("experiment");
                            response["experiment_body_omitted"] =
                                json!("RESPONSE_BUDGET_USE_IMMUTABLE_EXPERIMENT_REFERENCE");
                        }
                        if serde_json::to_vec(&response)
                            .map_err(|e| e.to_string())?
                            .len()
                            > 10240
                        {
                            return Err("DECISION_RESPONSE_LIMIT".into());
                        }
                        return Ok(response);
                    }
                    expected_revision = record.revision.checked_sub(1);
                    next = record.previous_decision_artifact;
                }
                Err("DECISION_NOT_FOUND".into())
            }
            _ => Err("INVALID_RESEARCH_REQUEST".into()),
        }
    }

    fn decision_provenance(&self, job: &jobs::Job) -> Result<String, String> {
        let artifact = job.artifact.as_deref().ok_or("RESULT_NOT_READY")?;
        let manifest: Value = read_verified_result(&self.artifacts, artifact)?;
        super::result::require_named_lineage(&self.artifacts, job, &manifest)?;
        let experiment = manifest
            .get("experiment_artifact")
            .and_then(Value::as_str)
            .ok_or("DECISION_PROVENANCE_UNAVAILABLE")?;
        if manifest["kind"] == "graph_grid" {
            // GraphGrid's full export has a different, bounded row-page shape
            // than the historical 50-row replay; v2 has a separate selection proof.
            // Bind the experiment and dataset before reading source chunks;
            // the *selected leaf* gets the shared typed lineage proof below.
            let inputs: Value = read_verified_result(&self.artifacts, experiment)?;
            let expected_input = match manifest["schema"].as_str() {
                Some("okx.research.graph-grid/v1") => "okx.research.graph-grid-input/v1",
                Some("okx.research.graph-grid/v2") => "okx.research.graph-grid-input/v2",
                _ => return Err("DECISION_PROVENANCE_MISMATCH".into()),
            };
            if manifest["trading_authority"] != false
                || inputs["schema"] != expected_input
                || inputs["dataset_artifact"] != manifest["dataset_artifact"]
                || inputs["dataset_hash"] != manifest["dataset_hash"]
                || manifest["variant_artifacts"].as_array().is_none()
                || manifest["row_pages"].as_array().is_none()
            {
                return Err("DECISION_PROVENANCE_MISMATCH".into());
            }
        } else {
            // The shared export proof already verifies every source page.
            // Do not decode the same dataset a second time for annotations.
            verify_export_integrity(&self.artifacts, &manifest)?;
            return Ok(experiment.to_owned());
        }
        let dataset = manifest
            .get("dataset_artifact")
            .and_then(Value::as_str)
            .ok_or("DECISION_PROVENANCE_UNAVAILABLE")?;
        let dataset_manifest: Value = read_verified_result(&self.artifacts, dataset)?;
        let chunks = dataset_manifest
            .get("chunks")
            .and_then(Value::as_array)
            .ok_or("DECISION_PROVENANCE_UNAVAILABLE")?;
        if chunks.len() > 245 {
            return Err("DECISION_DATASET_LIMIT".into());
        }
        for chunk in chunks {
            let id = chunk.as_str().ok_or("DECISION_PROVENANCE_UNAVAILABLE")?;
            let _: Vec<Value> = read_verified_result(&self.artifacts, id)?;
        }
        Ok(experiment.to_owned())
    }

    fn read_decision(
        &self,
        id: &str,
        job: &jobs::Job,
        experiment: &str,
    ) -> Result<Decision, String> {
        let record: Decision = read_verified_result(&self.artifacts, id)?;
        if record.job_id != job.id
            || Some(&record.result_artifact) != job.artifact.as_ref()
            || record.experiment_artifact != experiment
            || record.revision == 0
            || record.revision > MAX_REVISIONS
            || (record.revision == 1) != record.previous_decision_artifact.is_none()
        {
            return Err("DECISION_PROVENANCE_MISMATCH".into());
        }
        let root: Value = read_verified_result(&self.artifacts, &record.result_artifact)?;
        if root["kind"] == "graph_grid" {
            let selected = record
                .graph_variant
                .as_ref()
                .filter(|selected| {
                    if selected.selection_artifact.is_some() {
                        record.schema == DECISION_V3
                    } else {
                        record.schema == DECISION_V2
                    }
                })
                .ok_or("DECISION_GRAPH_VARIANT_MISMATCH")?;
            let variants = root["variant_artifacts"]
                .as_array()
                .ok_or("DECISION_GRAPH_GRID_INVALID")?;
            let index = variants
                .iter()
                .position(|candidate| candidate.as_str() == Some(selected.leaf_result.as_str()))
                .ok_or("DECISION_GRAPH_VARIANT_MISMATCH")?;
            let lineage = verify_graph_grid_variant_lineage(&self.artifacts, &root, index)?;
            let selection_valid = match (
                &selected.selection_basis,
                selected.selection_artifact.as_deref(),
            ) {
                (GraphVariantSelectionBasis::ManualPostOosAnnotation, None) => true,
                (GraphVariantSelectionBasis::TrainOnlyDeterministicSelection, Some(proof_id)) => {
                    if root["schema"] != "okx.research.graph-grid/v2"
                        || root["selection_artifact"] != proof_id
                    {
                        false
                    } else {
                        let proof = verify_grid_train_selection(&self.artifacts, &root)?;
                        proof["selected"]["leaf_result"] == selected.leaf_result
                            && proof["selected"]["variant_id"] == selected.variant_id
                            && proof["selected"]["graph_hash"] == selected.graph_hash
                    }
                }
                _ => false,
            };
            if selected.variant_id != lineage.variant_id
                || selected.graph_hash != lineage.graph_hash
                || selected.leaf_result != lineage.leaf_id
                || !selection_valid
            {
                return Err("DECISION_GRAPH_VARIANT_MISMATCH".into());
            }
        } else if record.schema != DECISION_V1 || record.graph_variant.is_some() {
            return Err("DECISION_PROVENANCE_MISMATCH".into());
        }
        Ok(record)
    }
}

#[cfg(test)]
#[path = "tests/decision.rs"]
mod tests;
