//! Bounded projection of a descriptive two-port Research result.
use super::{
    joint_contracts::{JointGraphManifest, JointGraphRow},
    result::read_bounded_evidence,
    result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::ResearchResultView;
use serde_json::{Value, json};

fn bounded_sample(
    store: &ResearchArtifactStore,
    root: &JointGraphManifest,
) -> Result<Vec<JointGraphRow>, String> {
    let rows: Vec<JointGraphRow> = read_bounded_evidence(store, &root.row_pages[0])?;
    if rows.len() != root.sample_rows
        || rows
            .iter()
            .enumerate()
            .any(|(index, row)| !row.valid(&root.primary, index, root.gate))
    {
        return Err("JOINT_GRAPH_RESULT_SAMPLE_INVALID".into());
    }
    Ok(rows)
}

pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    result_id: &str,
    expires_at_ms: Option<u64>,
    root: &JointGraphManifest,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    match view {
        ResearchResultView::Summary => {
            let rows = bounded_sample(store, root)?;
            Ok(json!({
                "view":"summary",
                "schema":root.schema,
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "summary":root.summary,
                "join":root.join,
                "gate":root.gate,
                "primary":root.primary,
                "secondary":root.secondary,
                "primary_graph":root.primary_graph,
                "secondary_graph":root.secondary_graph,
                "quality":root.quality,
                "rows":rows,
                "sample_scope":root.sample_scope,
                "total_rows":root.sample_rows,
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            root.require_revisions()?;
            let a = result_integrity::checked_typed_port(store, &root.primary)?;
            let b = result_integrity::checked_typed_port(store, &root.secondary)?;
            let sample = bounded_sample(store, root)?;
            Ok(json!({
                "view":"export",
                "schema":"okx.research.joint-graph-export/v1",
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "integrity":{
                    "quality":"immutable_sources_verified_publication_unverified",
                    "source_artifacts":[a,b],
                    "sample_rows_checksum_verified":true,
                    "sample_rows":sample.len(),
                    "semantic_reexecution_verified":false,
                    "operation_revisions_verified":true,
                    "operation_revisions":root.operation_revisions,
                    "historical_publication_verified":false,
                    "semantics":"descriptive_two_native_graphs_no_trades_or_portfolio",
                },
                "summary":root.summary,
                "join":root.join,
                "gate":root.gate,
                "primary_graph":root.primary_graph,
                "secondary_graph":root.secondary_graph,
                "side_effects":"none",
            }))
        }
        _ => Err("JOINT_GRAPH_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
