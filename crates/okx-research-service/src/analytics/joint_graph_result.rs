//! Versioned, bounded projection of the descriptive two-native-graph study.
//! No trade/equity view is produced from Boolean observations.
use super::{
    joint_graph::JOINT_GRAPH_RESULT_SCHEMA, result::read_verified_result, result_integrity,
};
use okx_research::ResearchArtifactStore;
use okx_research_protocol::analytics::ResearchResultView;
use serde_json::{Value, json};

fn checked_root(root: &Value) -> Result<(&Value, &Value), String> {
    if root["kind"] != "joint_graph"
        || root["schema"] != JOINT_GRAPH_RESULT_SCHEMA
        || root["data_mode"] != "counterfactual"
        || root["publication_time_verified"] != false
        || root["sample_scope"] != "first_50_decisions_only"
        || root["summary"]["semantics"]
            != "descriptive_two_native_graphs_boolean_gate_no_positions_or_trades"
        || !root["summary"]["strategy_signal"].is_null()
        || !root["summary"]["position_model"].is_null()
        || !root["summary"]["trade_count"].is_null()
        || !root["summary"]["portfolio_pnl"].is_null()
    {
        return Err("JOINT_GRAPH_RESULT_MANIFEST_INVALID".into());
    }
    Ok((&root["primary"], &root["secondary"]))
}

fn bounded_sample(store: &ResearchArtifactStore, root: &Value) -> Result<Vec<Value>, String> {
    let refs = root["row_pages"]
        .as_array()
        .ok_or("JOINT_GRAPH_RESULT_SAMPLE_INVALID")?;
    let count = root["sample_rows"]
        .as_u64()
        .ok_or("JOINT_GRAPH_RESULT_SAMPLE_INVALID")?;
    if refs.len() != 1 || !(1..=50).contains(&count) || root["total_rows"].as_u64() != Some(count) {
        return Err("JOINT_GRAPH_RESULT_SAMPLE_INVALID".into());
    }
    let id = refs[0]
        .as_str()
        .ok_or("JOINT_GRAPH_RESULT_SAMPLE_INVALID")?;
    let rows: Vec<Value> = read_verified_result(store, id)?;
    if rows.len() != count as usize
        || rows.iter().any(|row| {
            row["decision_closed_ms"].as_u64().is_none()
                || ["primary_signal", "secondary_signal", "combined_signal"]
                    .into_iter()
                    .any(|field| !row[field].is_null() && row[field] != 0.0 && row[field] != 1.0)
                || (!row["secondary_unavailable_reason"].is_null()
                    && !matches!(
                        row["secondary_unavailable_reason"].as_str(),
                        Some(
                            "JOINT_NO_COMPLETED_SOURCE_BAR"
                                | "JOINT_NO_EXACT_CLOSE"
                                | "JOINT_SOURCE_VALUE_MISSING"
                                | "JOINT_SOURCE_BAR_STALE"
                        )
                    ))
        })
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
    root: &Value,
    cursor: Option<&str>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    let (primary, secondary) = checked_root(root)?;
    match view {
        ResearchResultView::Summary => {
            let rows = bounded_sample(store, root)?;
            Ok(json!({
                "view":"summary",
                "schema":JOINT_GRAPH_RESULT_SCHEMA,
                "job_id":job_id,
                "result_id":result_id,
                "expires_at_ms":expires_at_ms,
                "summary":root["summary"],
                "join":root["join"],
                "gate":root["gate"],
                "primary":primary,
                "secondary":secondary,
                "primary_graph":root["primary_graph"],
                "secondary_graph":root["secondary_graph"],
                "quality":root["quality"],
                "rows":rows,
                "sample_scope":"first_50_decisions_only",
                "total_rows":root["sample_rows"],
                "next_cursor":null,
            }))
        }
        ResearchResultView::Export => {
            let a = result_integrity::checked_port(store, primary)?;
            let b = result_integrity::checked_port(store, secondary)?;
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
                    "historical_publication_verified":false,
                    "semantics":"descriptive_two_native_graphs_no_trades_or_portfolio",
                },
                "summary":root["summary"],
                "join":root["join"],
                "gate":root["gate"],
                "primary_graph":root["primary_graph"],
                "secondary_graph":root["secondary_graph"],
                "side_effects":"none",
            }))
        }
        _ => Err("JOINT_GRAPH_RESULT_VIEW_UNSUPPORTED".into()),
    }
}
