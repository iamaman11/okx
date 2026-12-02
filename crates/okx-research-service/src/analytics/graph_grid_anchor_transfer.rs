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

fn required<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid)
}

fn number(value: &Value, field: &str) -> Result<u64, String> {
    value[field].as_u64().ok_or_else(invalid)
}

fn money(value: &Value, field: &str) -> Result<f64, String> {
    value[field]
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(invalid)
}

#[derive(Clone)]
struct VerifiedGrid {
    root: Value,
    selected: Value,
    input: Value,
    dataset: Value,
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
        let root: Value = result::read_verified_result(&self.artifacts, &reference.result_id)?;
        result::require_named_lineage(&self.artifacts, &job, &root)?;
        if root["schema"] != SOURCE_SCHEMA
            || root["kind"] != "graph_grid"
            || root["trading_authority"] != false
            || root["summary"]["selection"] != "train_only_common_window_sharpe_v1"
        {
            return Err(invalid());
        }
        let count = number(&root, "total_rows")?;
        if !(1..=MAX_SOURCE_VARIANTS).contains(&count) {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_LIMIT_EXCEEDED".into());
        }
        let selected = graph_grid_selection::verify_grid_train_selection(&self.artifacts, &root)?;
        let selection_id = required(&root, "selection_artifact")?.to_owned();
        let input: Value =
            result::read_verified_result(&self.artifacts, required(&root, "experiment_artifact")?)?;
        let dataset: Value =
            result::read_verified_result(&self.artifacts, required(&root, "dataset_artifact")?)?;
        if input["schema"] != "okx.research.graph-grid-input/v2"
            || input["dataset_artifact"] != root["dataset_artifact"]
            || dataset["dataset_hash"] != root["dataset_hash"]
            || input["instrument"] != dataset["instrument"]
            || input["timeframe_ms"] != dataset["timeframe_ms"]
            || input["range"]["start_ms"] != dataset["start_ms"]
            || input["range"]["end_ms"] != dataset["end_ms"]
            || input["historical_publication_time_verified"] != false
            || input["trading_authority"] != false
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
        let candidates = grid.selected["candidates"].as_array().ok_or_else(invalid)?;
        let rank_index = candidates
            .iter()
            .position(|row| row["variant_id"] == anchor_variant_id)
            .ok_or("GRAPH_GRID_ANCHOR_TRANSFER_CANDIDATE_MISSING")?;
        if candidates[rank_index]["graph_hash"] != anchor_graph_hash {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_ANCHOR_GRAPH_MISMATCH".into());
        }
        // Ranked selection order differs from the original Grid row order.
        // Lineage indexes the ORIGINAL row; map by the SHA-bound leaf identity,
        // never by the train rank to avoid silently evaluating another graph.
        let selected_leaf = required(&candidates[rank_index], "leaf_result")?;
        let index = grid.root["variant_artifacts"]
            .as_array()
            .and_then(|items| items.iter().position(|id| id == selected_leaf))
            .ok_or_else(invalid)?;
        let lineage = graph_grid_lineage::verify_graph_grid_variant_lineage(
            &self.artifacts,
            &grid.root,
            index,
        )?;
        if lineage.variant_id != anchor_variant_id
            || lineage.graph_hash != anchor_graph_hash
            || candidates[rank_index]["leaf_result"] != lineage.leaf_id
        {
            return Err(invalid());
        }
        let metrics = &lineage.leaf["graph_oos"]["holdout"]["summary"];
        let pnl = money(metrics, "pnl")?;
        let fees = money(metrics, "fees")?;
        let trades = usize::try_from(number(metrics, "trades")?).map_err(|_| invalid())?;
        if fees < 0.0 || lineage.leaf["summary"] != *metrics {
            return Err(invalid());
        }
        let start = number(&grid.dataset, "start_ms")?;
        let end = number(&grid.dataset, "end_ms")?;
        let timeframe = number(&grid.dataset, "timeframe_ms")?;
        let total = number(&grid.dataset, "bar_count")?;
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
            || lineage.leaf["graph_oos"]["holdout_range"]
                != json!({"start_ms":oos_start,"end_ms":end})
            || lineage.leaf["code_version"] != replay::CAUSAL_REPLAY_VERSION
        {
            return Err(invalid());
        }
        let local = &grid.selected["selected"];
        let (local_selected_variant_id, local_selected_graph_hash) = if local.is_null() {
            (None, None)
        } else {
            (
                Some(required(local, "variant_id")?.to_owned()),
                Some(required(local, "graph_hash")?.to_owned()),
            )
        };
        Ok(GraphGridAnchorTransferSource {
            source_job_id: grid.reference.job_id.clone(),
            source_artifact: grid.reference.result_id.clone(),
            dataset_artifact: required(&grid.root, "dataset_artifact")?.to_owned(),
            selection_artifact: grid.selection_id.clone(),
            instrument: required(&grid.dataset, "instrument")?.to_owned(),
            timeframe_ms: timeframe,
            dataset_start_ms: start,
            dataset_end_ms: end,
            oos_start_ms: oos_start,
            oos_end_ms: end,
            holdout_bar_count: usize::try_from(total - split).map_err(|_| invalid())?,
            replay_code_version: required(&lineage.leaf, "code_version")?.to_owned(),
            anchor_variant_id: anchor_variant_id.to_owned(),
            anchor_graph_hash: anchor_graph_hash.to_owned(),
            baseline_execution_hash: okx_research::canonical_sha256(&grid.input["execution"])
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
                .checked_add(number(&grid.root, "total_rows")?)
                .ok_or("GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_LIMIT_EXCEEDED")?;
            if rows > MAX_TOTAL_VARIANTS {
                return Err("GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_LIMIT_EXCEEDED".into());
            }
            grids.push(grid);
        }
        let selected = &grids[0].selected["selected"];
        let anchor_variant_id = required(selected, "variant_id")
            .map_err(|_| "GRAPH_GRID_ANCHOR_TRANSFER_NO_TRAIN_WINNER")?;
        let anchor_graph_hash = required(selected, "graph_hash")
            .map_err(|_| "GRAPH_GRID_ANCHOR_TRANSFER_NO_TRAIN_WINNER")?;
        // The original training decision predates ALL target source windows.
        let anchor_end = number(&grids[0].dataset, "end_ms")?;
        let earliest_target = grids
            .iter()
            .skip(1)
            .map(|grid| number(&grid.dataset, "start_ms"))
            .collect::<Result<Vec<_>, _>>()?;
        if earliest_target.iter().any(|start| *start < anchor_end) {
            return Err("GRAPH_GRID_ANCHOR_TRANSFER_TARGET_PRECEDES_ANCHOR".into());
        }
        let economics = &grids[0].dataset["economic_basis"];
        if grids
            .iter()
            .skip(1)
            .any(|g| g.dataset["economic_basis"] != *economics)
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
                let reference = |source: &GraphGridAnchorTransferSource| {
                    json!({
                        "job_id":source.source_job_id,
                        "result_artifact":source.source_artifact,
                        "dataset_artifact":source.dataset_artifact,
                        "selection_artifact":source.selection_artifact,
                    })
                };
                service
                    .artifacts
                    .publish_evidence(&json!({
                        "schema":ROOT_SCHEMA,
                        "kind":"graph_grid_anchor_transfer",
                        "producer":service.producer,
                        "anchor":reference(&report.anchor),
                        "targets":report.targets.iter().map(reference).collect::<Vec<_>>(),
                        "report":report,
                        "fixed_anchor_choice_verified":true,
                        "selection_uses_holdout":false,
                        "oos_ranking_performed":false,
                        "statistical_significance_verified":false,
                        "trading_authority":false,
                    }))
                    .map(|pair| pair.0)
                    .map_err(|e| e.to_string())
            })
            .await
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    service: &AnalyticsService,
    job_id: &str,
    root_id: &str,
    expires_at_ms: Option<u64>,
    root: &Value,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    const BAD: &str = "GRAPH_GRID_ANCHOR_TRANSFER_RESULT_INVALID";
    let report = &root["report"];
    if root["schema"] != ROOT_SCHEMA
        || root["kind"] != "graph_grid_anchor_transfer"
        || root["fixed_anchor_choice_verified"] != true
        || root["selection_uses_holdout"] != false
        || root["oos_ranking_performed"] != false
        || root["statistical_significance_verified"] != false
        || root["trading_authority"] != false
        || report["schema"] != ROOT_SCHEMA
        || report["fixed_anchor_choice_verified"] != true
        || report["source_set_preregistration_verified"] != false
        || report["statistical_independence_verified"] != false
        || report["statistical_significance_verified"] != false
        || report["selection_uses_holdout"] != false
        || report["oos_ranking_performed"] != false
        || report["trading_authority"] != false
    {
        return Err(BAD.into());
    }
    let targets = report["targets"]
        .as_array()
        .filter(|x| (1..=8).contains(&x.len()))
        .ok_or(BAD)?;
    let ref_targets = root["targets"]
        .as_array()
        .filter(|x| x.len() == targets.len())
        .ok_or(BAD)?;
    let same_reference = |saved: &Value, source: &Value| {
        saved["job_id"] == source["source_job_id"]
            && saved["result_artifact"] == source["source_artifact"]
            && saved["dataset_artifact"] == source["dataset_artifact"]
            && saved["selection_artifact"] == source["selection_artifact"]
    };
    if !same_reference(&root["anchor"], &report["anchor"])
        || report["target_period_count"].as_u64() != Some(targets.len() as u64)
        || report["period_count"].as_u64() != Some(targets.len() as u64 + 1)
        || report["result_hash"].as_str().is_none()
        || ref_targets
            .iter()
            .zip(targets)
            .any(|(r, t)| !same_reference(r, t))
    {
        return Err(BAD.into());
    }
    let metadata = json!({
        "job_id":job_id,"artifact":root_id,"expires_at_ms":expires_at_ms,
        "result_hash":report["result_hash"],"anchor_variant_id":report["anchor"]["anchor_variant_id"],
        "anchor_graph_hash":report["anchor"]["anchor_graph_hash"],
        "anchor_dataset_end_ms":report["anchor"]["dataset_end_ms"],
        "target_period_count":targets.len(),"period_count":targets.len()+1,
        "fixed_anchor_choice_verified":true,
        "source_set_preregistration_verified":false,
        "statistical_significance_verified":false,
        "trading_authority":false,"portfolio_compounding":"not_performed",
    });
    if matches!(view, ResearchResultView::Summary) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        return Ok(json!({
            "view":"summary","metadata":metadata,
            "anchor":report["anchor"],
            "target_summary":report["target_summary"],
            "local_selection_agreement_count":report["local_selection_agreement_count"],
            "local_selection_disagreement_count":report["local_selection_disagreement_count"],
            "local_selection_missing_count":report["local_selection_missing_count"],
            "total_rows":targets.len(),"returned_rows":0,"next_cursor":null,
        }));
    }
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        let anchor_ref = CompareResultRef {
            job_id: required(&root["anchor"], "job_id")?.to_owned(),
            result_id: required(&root["anchor"], "result_artifact")?.to_owned(),
        };
        let target_refs = ref_targets
            .iter()
            .map(|row| {
                Ok(CompareResultRef {
                    job_id: required(row, "job_id")?.to_owned(),
                    result_id: required(row, "result_artifact")?.to_owned(),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let current_version = report["replay_code_version"] == replay::CAUSAL_REPLAY_VERSION;
        let recomputed = if current_version {
            let fresh = service.verified_anchor_transfer_sources(&anchor_ref, &target_refs)?;
            if serde_json::to_value(fresh).map_err(|_| BAD)? != *report {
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
                let source: Value =
                    result::read_verified_result(&service.artifacts, &reference.result_id)?;
                result::require_named_lineage(&service.artifacts, &job, &source)?;
                if source["schema"] != SOURCE_SCHEMA
                    || source["kind"] != "graph_grid"
                    || source["trading_authority"] != false
                {
                    return Err("GRAPH_GRID_ANCHOR_TRANSFER_SOURCE_MISMATCH".into());
                }
            }
            false
        };
        return Ok(json!({
            "schema":"okx.research.graph-grid-anchor-transfer-export/v1",
            "view":"export","job_id":job_id,"result_id":root_id,
            "result_hash":report["result_hash"],"target_period_count":targets.len(),
            "integrity":{
                "quality":if recomputed {"partial"} else {"not_verified"},
                "root_checksum_verified":true,
                "source_manifest_verified":recomputed,
                "train_selection_structure_verified":recomputed,
                "fixed_anchor_choice_verified":recomputed,
                "descriptive_aggregation_recomputed":recomputed,
                "semantic_reexecution_verified":false,
                "source_set_preregistration_verified":false,
                "historical_publication_time_verified":false,
                "statistical_independence_verified":false,
                "statistical_significance_verified":false,
                "reason_code":if recomputed {Value::Null} else {json!("REPLAY_VERSION_UNSUPPORTED")},
            },
            "side_effects":"none","trading_authority":false,
        }));
    }
    if !matches!(view, ResearchResultView::Variants) {
        return Err("GRAPH_GRID_ANCHOR_TRANSFER_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |token| token.offset);
    if offset >= targets.len() {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let count = usize::from(limit).min(2).min(targets.len() - offset);
    let rows = targets[offset..offset + count].to_vec();
    let next_cursor = if offset + count < targets.len() {
        Some(
            cursor::Cursor::new(job_id, root_id, root_id, view, offset + count, None)
                .encode(signing_key)?,
        )
    } else {
        None
    };
    let response = json!({
        "view":"variants","metadata":metadata,
        "rows":rows,"returned_rows":count,"total_rows":targets.len(),
        "next_cursor":next_cursor,
    });
    if serde_json::to_vec(&response).map_err(|_| BAD)?.len() > MAX_RESPONSE_BYTES {
        return Err("GRAPH_GRID_ANCHOR_TRANSFER_RESPONSE_TOO_LARGE".into());
    }
    Ok(response)
}
