//! Native Research result presentation: artifact integrity, export verification,
//! bounded paging, and signed cursors. No SQL mutation or research execution.
use super::{
    AnalyticsService, basket_backtest, benchmark,
    contracts::{
        BatchInstrument, BatchManifest, BatchProduct, BatchSummary, ExperimentInputs,
        GRAPH_GRID_PAGE_CAPACITY, GraphGridManifest, ReplayManifest,
    },
    cursor, event_study,
    experiment_sources::{self, DatasetProof, FundingProof},
    graph_grid_anchor_transfer, graph_grid_cost_stress, graph_grid_lineage,
    graph_grid_oos_cost_stress, graph_grid_oos_multi_period_robustness,
    graph_grid_oos_temporal_attribution, graph_grid_proof, hypothesis, jobs,
    joint_contracts::{JointGraphManifest, JointSeriesManifest},
    joint_graph_result, joint_result, linear_backtest,
    market::{MarketPages, MarketRow},
    multivariate,
    pair_contracts::{LaggedRoot, ResidualRoot, SensitivityRoot, WalkForwardRoot},
    pair_lagged_result, pair_residual_result, pair_sensitivity_result, pair_walk_forward_result,
    pin_dataset, portfolio_anchor_transfer_result, portfolio_backtest,
    portfolio_contracts::{PortfolioKind, PortfolioRoot, TransferRoot, ValidationRoot},
    portfolio_joint_gate, portfolio_validation_result, result_reexecution,
};
use okx_research::{ArtifactId, ResearchArtifactStore, strategy_registry as replay};
use okx_research_protocol::analytics::ResearchResultView;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;

/// Export quality is a claim about all proof layers, not just valid SHA pages.
#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ExportIntegrityQuality {
    Complete,
    Partial,
}

#[derive(Clone, Copy, serde::Serialize)]
enum ExportEvidenceScope {
    #[serde(rename = "result_pages_sources_and_replay_semantics")]
    SourcesAndReplaySemantics,
    #[serde(rename = "result_pages_and_replay_sources")]
    ReplaySources,
    #[serde(rename = "result_pages_or_partial_sources")]
    PartialSources,
}

#[derive(Serialize)]
struct PageProof {
    rows: u64,
    pages: usize,
    page_refs_sha256: String,
}

#[derive(Serialize)]
struct ExperimentProof {
    artifact: ArtifactId,
    checksum_verified: bool,
    references_match: bool,
    reference_capture_verified: bool,
    funding_replay_attribution_verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_revisions: Option<okx_strategy_core::query_plan::CompositionRevisions>,
    dataset: DatasetProof,
    funding_capture: FundingProof,
}

#[derive(Serialize)]
pub(super) struct ExportIntegrity {
    quality: ExportIntegrityQuality,
    evidence_scope: ExportEvidenceScope,
    pub(super) counts_verified: bool,
    checksums_verified: bool,
    dataset_verified: bool,
    funding_capture_verified: bool,
    pub(super) sources_verified: bool,
    pub(super) summary_trades_reconciled: bool,
    pub(super) semantic_reexecution_verified: bool,
    trades: Option<PageProof>,
    rows: Option<PageProof>,
    equity: Option<PageProof>,
    experiment: Option<ExperimentProof>,
    pub(super) reexecution: result_reexecution::ReexecutionProof,
}

impl ExportIntegrity {
    pub(super) fn complete(&self) -> bool {
        matches!(self.quality, ExportIntegrityQuality::Complete)
    }
}

// The immutable artifact is deliberately still read as JSON: different
// versioned producers have different result bodies. Presentation, however,
// has a finite owner-owned shape and must not be assembled by indexing a
// second mutable JSON object. The Option fields below intentionally serialize
// as explicit nulls unless a public field was historically conditional.
#[cfg(test)]
#[derive(Serialize)]
struct GridResultMetadata<'a> {
    selected: Option<&'a Value>,
    train: Option<&'a Value>,
    test: Option<&'a Value>,
    split_index: Option<&'a Value>,
    train_dataset_hash: Option<&'a Value>,
    train_range: Option<&'a Value>,
    test_range: Option<&'a Value>,
    warmup_bars: Option<&'a Value>,
    seed: Option<&'a Value>,
    strategy_id: Option<&'a Value>,
    selection_warning: Option<&'a Value>,
}

#[cfg(test)]
#[derive(Serialize)]
struct ResultMetadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    summary: Option<&'a Value>,
    economic_audit: Option<&'a Value>,
    grid: Option<GridResultMetadata<'a>>,
    dataset_hash: Option<&'a Value>,
    code_version: Option<&'a Value>,
    producer: Option<&'a Value>,
    result_hash: Option<&'a Value>,
    experiment_artifact: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    graph_signal: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    graph_oos: Option<&'a Value>,
}

#[cfg(test)]
impl<'a> ResultMetadata<'a> {
    fn new(
        job_id: &'a str,
        artifact: &'a str,
        expires_at_ms: Option<u64>,
        root: &'a Value,
    ) -> Self {
        let summary = root
            .get("summary")
            .or_else(|| root.pointer("/test/summary"));
        Self {
            job_id,
            artifact,
            expires_at_ms,
            summary,
            economic_audit: root.get("economic_audit"),
            grid: root.get("grid").map(|grid| GridResultMetadata {
                selected: grid.get("selected"),
                train: grid.get("train"),
                test: root.get("summary"),
                split_index: grid.get("split_index"),
                train_dataset_hash: grid.get("train_dataset_hash"),
                train_range: grid.get("train_range"),
                test_range: grid.get("test_range"),
                warmup_bars: grid.get("warmup_bars"),
                seed: grid.get("seed"),
                strategy_id: grid.get("strategy_id"),
                selection_warning: grid.get("selection_warning"),
            }),
            dataset_hash: root.get("dataset_hash"),
            code_version: root.get("code_version"),
            producer: root.get("producer"),
            result_hash: root.get("hash"),
            experiment_artifact: root.get("experiment_artifact"),
            graph_signal: root.get("graph_signal"),
            graph_oos: root.get("graph_oos").filter(|entry| !entry.is_null()),
        }
    }
}

#[derive(Serialize)]
struct BatchSummaryRow<'a> {
    index: usize,
    instrument: &'a str,
    product: Option<&'a BatchProduct>,
    quote_currency: Option<&'a str>,
    net_pnl_exact: Option<&'a str>,
    economic_audit: Option<&'a okx_research::economic_audit::ReplayEconomicAudit>,
    state: &'static str,
    reason_code: Option<&'a str>,
    artifact: Option<&'a ArtifactId>,
    dataset_hash: Option<&'a str>,
    trades_cursor: Option<&'a str>,
}

impl<'a> BatchSummaryRow<'a> {
    fn from_row(row: &'a BatchInstrument) -> Self {
        match row {
            BatchInstrument::Completed(row) => Self {
                index: row.index,
                instrument: &row.instrument,
                product: Some(&row.product),
                quote_currency: Some(&row.quote_currency),
                net_pnl_exact: Some(&row.summary.pnl_exact),
                economic_audit: Some(&row.economic_audit),
                state: "completed",
                reason_code: None,
                artifact: Some(&row.artifact),
                dataset_hash: Some(&row.dataset_hash),
                trades_cursor: Some(&row.trades_cursor),
            },
            BatchInstrument::Failed(row) => Self {
                index: row.index,
                instrument: &row.instrument,
                product: None,
                quote_currency: None,
                net_pnl_exact: None,
                economic_audit: None,
                state: "failed",
                reason_code: Some(&row.reason_code),
                artifact: None,
                dataset_hash: None,
                trades_cursor: None,
            },
        }
    }
}

#[derive(Serialize)]
struct BatchResultMetadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    summary: &'a BatchSummary,
    producer: Option<&'a crate::producer::Producer>,
    economic_audit: (),
    grid: (),
    dataset_hash: (),
    code_version: (),
    result_hash: (),
    experiment_artifact: (),
}

#[derive(Serialize)]
pub(super) struct ResultPage<R: Serialize, M: Serialize> {
    pub(super) view: &'static str,
    pub(super) metadata: M,
    pub(super) rows: R,
    pub(super) total_rows: usize,
    pub(super) returned_rows: usize,
    pub(super) next_cursor: Option<String>,
}

/// Derived readback reports distinguish bounded partial proof from a
/// structural read that did not perform the requested semantic computation.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DerivedExportQuality {
    Partial,
    NotVerified,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(super) enum DerivedExportReason {
    ReplayVersionUnsupported,
    ReexecutionBudgetExceeded,
}

#[derive(Clone, Copy, Serialize)]
struct MarketSummary<'a> {
    kind: &'static str,
    result_artifact: &'a str,
    total_rows: usize,
    sources: &'a [okx_analysis::query_plan::Source],
    read_data_via: &'static [&'static str],
}

#[derive(Serialize)]
struct MarketResultMetadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    summary: MarketSummary<'a>,
    economic_audit: (),
    grid: (),
    dataset_hash: (),
    code_version: (),
    producer: Option<&'a crate::producer::Producer>,
    result_hash: (),
    experiment_artifact: (),
}

#[derive(Serialize)]
struct MarketTradesPage<'a> {
    view: &'static str,
    metadata: MarketResultMetadata<'a>,
    assumptions: (),
    job_id: &'a str,
    artifact: &'a str,
    summary: MarketSummary<'a>,
    rows: Vec<MarketRow>,
    total_rows: usize,
    returned_rows: usize,
    next_cursor: Option<String>,
}

#[cfg(test)]
#[derive(Serialize)]
struct TradesPage<'a> {
    view: &'static str,
    metadata: ResultMetadata<'a>,
    assumptions: Option<&'a Value>,
    job_id: &'a str,
    artifact: &'a str,
    summary: Option<&'a Value>,
    rows: Vec<Value>,
    total_rows: usize,
    returned_rows: usize,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct SourceExportPage<'a> {
    view: &'static str,
    schema: &'static str,
    job_id: &'a str,
    result_id: &'a str,
    leaf_id: &'a str,
    expires_at_ms: Option<u64>,
    integrity: ExportIntegrity,
    dataset_hash: (),
    result_hash: (),
    economic_audit: (),
    code_version: (),
    producer: Option<&'a crate::producer::Producer>,
    experiment_artifact: (),
    batch_summary: Option<&'a BatchSummary>,
    read_data_via: &'static [&'static str],
    side_effects: &'static str,
}

struct BatchProjection<'a> {
    job_id: &'a str,
    root_id: &'a str,
    leaf_id: &'a str,
    expires_at_ms: Option<u64>,
    cursor: Option<&'a str>,
    view: ResearchResultView,
}

fn project_batch(
    store: &ResearchArtifactStore,
    batch: &BatchManifest,
    projection: BatchProjection<'_>,
) -> Result<Value, String> {
    let BatchProjection {
        job_id,
        root_id,
        leaf_id,
        expires_at_ms,
        cursor,
        view,
    } = projection;
    if cursor.is_some() {
        return Err("INVALID_CURSOR".into());
    }
    let rows: Vec<BatchInstrument> = read_bounded_evidence(store, &batch.row_pages[0])?;
    if rows != batch.instruments {
        return Err("BATCH_PAGE_CONTENT_MISMATCH".into());
    }
    match view {
        ResearchResultView::Summary => {
            let metadata = BatchResultMetadata {
                job_id,
                artifact: root_id,
                expires_at_ms,
                summary: &batch.summary,
                producer: batch.producer.as_ref(),
                economic_audit: (),
                grid: (),
                dataset_hash: (),
                code_version: (),
                result_hash: (),
                experiment_artifact: (),
            };
            let rows = batch
                .instruments
                .iter()
                .map(BatchSummaryRow::from_row)
                .collect::<Vec<_>>();
            serialize_result_page(ResultPage {
                view: "summary",
                metadata,
                total_rows: rows.len(),
                returned_rows: rows.len(),
                rows,
                next_cursor: None,
            })
        }
        ResearchResultView::Export => serialize_result_page(SourceExportPage {
            view: "export",
            schema: "okx.research.export/448.1",
            job_id,
            result_id: root_id,
            leaf_id,
            expires_at_ms,
            integrity: ExportIntegrity {
                quality: ExportIntegrityQuality::Partial,
                evidence_scope: ExportEvidenceScope::PartialSources,
                counts_verified: true,
                checksums_verified: true,
                dataset_verified: false,
                funding_capture_verified: false,
                sources_verified: false,
                summary_trades_reconciled: false,
                semantic_reexecution_verified: false,
                trades: None,
                rows: Some(PageProof {
                    rows: batch.total_rows as u64,
                    pages: batch.row_pages.len(),
                    page_refs_sha256: okx_research::canonical_sha256(&batch.row_pages)
                        .map_err(|error| error.to_string())?,
                }),
                equity: None,
                experiment: None,
                reexecution: result_reexecution::ReexecutionProof::missing_inputs(),
            },
            dataset_hash: (),
            result_hash: (),
            economic_audit: (),
            code_version: (),
            producer: batch.producer.as_ref(),
            experiment_artifact: (),
            batch_summary: Some(&batch.summary),
            read_data_via: &["summary"],
            side_effects: "none",
        }),
        _ => Err("BATCH_INSTRUMENT_SELECTION_REQUIRED".into()),
    }
}

fn require_replay_lineage(
    store: &ResearchArtifactStore,
    job: &jobs::Job,
    replay: &ReplayManifest,
) -> Result<(), String> {
    if job.named_lineage.is_none() {
        return Ok(());
    }
    let missing = || "NAMED_HISTORICAL_LINEAGE_MISSING".to_owned();
    let input: ExperimentInputs = read_bounded_evidence(
        store,
        replay.experiment_artifact.as_ref().ok_or_else(missing)?,
    )?;
    require_replay_input_lineage(job, replay, &input)
}

pub(super) fn require_replay_input_lineage(
    job: &jobs::Job,
    replay: &ReplayManifest,
    input: &ExperimentInputs,
) -> Result<(), String> {
    let Some(lineage) = &job.named_lineage else {
        return Ok(());
    };
    let missing = || "NAMED_HISTORICAL_LINEAGE_MISSING".to_owned();
    if lineage.kind != jobs::NamedHistoricalKind::GraphBacktest || replay.graph_oos.is_none() {
        return Err(missing());
    }
    let evidence = input.named_graph_evidence.as_ref().ok_or_else(missing)?;
    if evidence.schema != super::named_graph::PinnedNamedGraphBacktestEvidence::SCHEMA {
        return Err(missing());
    }
    lineage.verify(&evidence.request)
}

#[derive(Serialize)]
struct ReplayGridMetadata<'a> {
    selected: &'a okx_analysis::operators::StrategyParameters,
    train: &'a replay::Summary,
    test: &'a replay::Summary,
    split_index: usize,
    train_dataset_hash: &'a str,
    train_range: &'a super::contracts::EvidenceRange,
    test_range: &'a super::contracts::EvidenceRange,
    warmup_bars: usize,
    seed: u64,
    strategy_id: &'a str,
    selection_warning: &'a str,
}

#[derive(Serialize)]
struct ReplayMetadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    summary: &'a replay::Summary,
    economic_audit: Option<&'a okx_research::economic_audit::ReplayEconomicAudit>,
    grid: Option<ReplayGridMetadata<'a>>,
    dataset_hash: &'a str,
    code_version: &'a str,
    producer: Option<&'a crate::producer::Producer>,
    result_hash: &'a str,
    experiment_artifact: Option<&'a ArtifactId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    graph_signal: Option<&'a okx_research::graph_signal::GraphSignalSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    graph_oos: Option<&'a super::contracts::GraphOosEvidence>,
}

#[derive(Serialize)]
struct ReplayTradesPage<'a> {
    view: &'static str,
    metadata: ReplayMetadata<'a>,
    assumptions: &'a [String],
    job_id: &'a str,
    artifact: &'a str,
    summary: &'a replay::Summary,
    rows: Vec<replay::Trade>,
    total_rows: usize,
    returned_rows: usize,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct ReplayExportPage<'a> {
    view: &'static str,
    schema: &'static str,
    job_id: &'a str,
    result_id: &'a str,
    leaf_id: &'a str,
    expires_at_ms: Option<u64>,
    integrity: ExportIntegrity,
    dataset_hash: &'a str,
    result_hash: &'a str,
    economic_audit: Option<&'a okx_research::economic_audit::ReplayEconomicAudit>,
    code_version: &'a str,
    producer: Option<&'a crate::producer::Producer>,
    experiment_artifact: Option<&'a ArtifactId>,
    batch_summary: (),
    read_data_via: &'static [&'static str],
    side_effects: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    graph_oos: Option<&'a super::contracts::GraphOosEvidence>,
}

struct ReplayProjection<'a> {
    job_id: &'a str,
    root: &'a str,
    leaf: &'a str,
    expires_at_ms: Option<u64>,
    cursor: Option<&'a str>,
    signed: Option<&'a cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    instrument: Option<u64>,
    signing_key: &'a [u8],
}

impl ReplayProjection<'_> {
    fn next(&self, offset: usize, total: usize, count: usize) -> Result<Option<String>, String> {
        if offset + count >= total {
            return Ok(None);
        }
        if count == 0 {
            return Err("RESULT_PAGE_TRUNCATED".into());
        }
        cursor::Cursor::new(
            self.job_id,
            self.root,
            self.leaf,
            self.view,
            offset + count,
            self.instrument,
        )
        .encode(self.signing_key)
        .map(Some)
    }
}

/// A page is a bounded, typed slice of one immutable result. Verify the
/// manifest layout and the exact size of every page that is actually read.
pub(super) fn read_page_window<T: DeserializeOwned>(
    store: &ResearchArtifactStore,
    refs: &[ArtifactId],
    total: usize,
    capacity: usize,
    offset: usize,
    limit: u16,
    continuation: bool,
) -> Result<Vec<T>, String> {
    if continuation && offset >= total {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    if refs.len() != total.div_ceil(capacity) || limit == 0 {
        return Err("RESULT_MANIFEST_INVALID".into());
    }
    let mut output = Vec::new();
    let mut position = offset;
    while output.len() < limit as usize && position < total {
        let index = position / capacity;
        let id = refs.get(index).ok_or("RESULT_PAGE_MISSING")?;
        let rows: Vec<T> = read_bounded_evidence(store, id)?;
        let expected = (total - index * capacity).min(capacity);
        if rows.len() != expected {
            return Err("RESULT_PAGE_TRUNCATED".into());
        }
        let within = position % capacity;
        let take = (limit as usize - output.len()).min(rows.len() - within);
        output.extend(rows.into_iter().skip(within).take(take));
        position += take;
    }
    Ok(output)
}

pub(super) fn trim_result_rows<T: Serialize>(rows: &mut Vec<T>) -> Result<(), String> {
    while rows.len() > 1 && serde_json::to_vec(rows).map_err(|e| e.to_string())?.len() > 6500 {
        rows.pop();
    }
    if rows.len() == 1 && serde_json::to_vec(rows).map_err(|e| e.to_string())?.len() > 6500 {
        return Err("RESULT_ROW_TOO_LARGE".into());
    }
    Ok(())
}

fn project_replay(
    store: &ResearchArtifactStore,
    replay: &ReplayManifest,
    projection: ReplayProjection<'_>,
) -> Result<Value, String> {
    if replay.summary.trades != replay.total_trades {
        return Err("EXPORT_REPLAY_COUNT_MISMATCH".into());
    }
    let metadata = ReplayMetadata {
        job_id: projection.job_id,
        artifact: projection.root,
        expires_at_ms: projection.expires_at_ms,
        summary: &replay.summary,
        economic_audit: replay.economic_audit.as_ref(),
        grid: replay.grid.as_ref().map(|grid| ReplayGridMetadata {
            selected: &grid.selected,
            train: &grid.train,
            test: &replay.summary,
            split_index: grid.split_index,
            train_dataset_hash: &grid.train_dataset_hash,
            train_range: &grid.train_range,
            test_range: &grid.test_range,
            warmup_bars: grid.warmup_bars,
            seed: grid.seed,
            strategy_id: &grid.strategy_id,
            selection_warning: &grid.selection_warning,
        }),
        dataset_hash: &replay.dataset_hash,
        code_version: &replay.code_version,
        producer: replay.producer.as_ref(),
        result_hash: &replay.hash,
        experiment_artifact: replay.experiment_artifact.as_ref(),
        graph_signal: replay.graph_signal.as_ref(),
        graph_oos: replay.graph_oos.as_ref(),
    };
    let offset = projection.signed.map_or(0, |token| token.offset);
    let continuation = projection.signed.is_some();
    match projection.view {
        ResearchResultView::Summary => {
            if projection.cursor.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            serialize_result_page(ResultPage {
                view: "summary",
                metadata,
                rows: Vec::<()>::new(),
                total_rows: 0,
                returned_rows: 0,
                next_cursor: None,
            })
        }
        ResearchResultView::Trades => {
            let mut rows: Vec<replay::Trade> = read_page_window(
                store,
                &replay.trade_pages,
                replay.total_trades,
                50,
                offset,
                projection.limit,
                continuation,
            )?;
            trim_result_rows(&mut rows)?;
            let next_cursor = projection.next(offset, replay.total_trades, rows.len())?;
            serialize_result_page(ReplayTradesPage {
                view: "trades",
                metadata,
                assumptions: &replay.summary.assumptions,
                job_id: projection.job_id,
                artifact: projection.root,
                summary: &replay.summary,
                total_rows: replay.total_trades,
                returned_rows: rows.len(),
                rows,
                next_cursor,
            })
        }
        ResearchResultView::Equity => {
            let mut rows: Vec<(u64, f64)> = read_page_window(
                store,
                &replay.equity_curve_pages,
                replay.total_equity_points,
                4096,
                offset,
                projection.limit,
                continuation,
            )?;
            trim_result_rows(&mut rows)?;
            let next_cursor = projection.next(offset, replay.total_equity_points, rows.len())?;
            serialize_result_page(ResultPage {
                view: "equity",
                metadata,
                total_rows: replay.total_equity_points,
                returned_rows: rows.len(),
                rows,
                next_cursor,
            })
        }
        ResearchResultView::Variants => {
            let variants = &replay.grid.as_ref().ok_or("VARIANTS_UNAVAILABLE")?.variants;
            if continuation && offset >= variants.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            let mut rows = variants
                .iter()
                .skip(offset)
                .take(projection.limit as usize)
                .collect::<Vec<_>>();
            trim_result_rows(&mut rows)?;
            let next_cursor = projection.next(offset, variants.len(), rows.len())?;
            serialize_result_page(ResultPage {
                view: "variants",
                metadata,
                total_rows: variants.len(),
                returned_rows: rows.len(),
                rows,
                next_cursor,
            })
        }
        ResearchResultView::Export => {
            if continuation {
                return Err("INVALID_CURSOR".into());
            }
            serialize_result_page(ReplayExportPage {
                view: "export",
                schema: "okx.research.export/448.1",
                job_id: projection.job_id,
                result_id: projection.root,
                leaf_id: projection.leaf,
                expires_at_ms: projection.expires_at_ms,
                integrity: verify_native_replay(store, replay)?,
                dataset_hash: &replay.dataset_hash,
                result_hash: &replay.hash,
                economic_audit: replay.economic_audit.as_ref(),
                code_version: &replay.code_version,
                producer: replay.producer.as_ref(),
                experiment_artifact: replay.experiment_artifact.as_ref(),
                batch_summary: (),
                read_data_via: &["trades", "equity"],
                side_effects: "none",
                graph_oos: replay.graph_oos.as_ref(),
            })
        }
    }
}

fn serialize_result_page(payload: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(payload).map_err(|_| "RESULT_VIEW_SERIALIZATION_FAILED".into())
}

/// Link the replay's immutable summary to its verified pages, and bind graph
/// declarations even when bounded semantic reexecution cannot run. This is a
/// structural proof, never a substitute for rerunning the native Rust replay.
#[cfg(test)]
fn verify_replay_manifest_links(
    inputs: Option<&Value>,
    manifest: &Value,
    has_trade_pages: bool,
) -> Result<bool, String> {
    if let Some(inputs) = inputs {
        let graph = inputs.get("graph_spec").filter(|value| !value.is_null());
        match graph {
            Some(graph)
                if graph["graph"].is_object() && manifest["graph_signal"] == graph["graph"] => {}
            None if manifest["graph_signal"].is_null() => {}
            _ => return Err("EXPORT_REPLAY_REFERENCE_MISMATCH".into()),
        }
        let policy = inputs
            .get("graph_oos_policy")
            .filter(|value| !value.is_null());
        match policy {
            Some(policy) if policy.is_object() && manifest["graph_oos"]["policy"] == *policy => {}
            None if manifest["graph_oos"].is_null() => {}
            _ => return Err("EXPORT_REPLAY_REFERENCE_MISMATCH".into()),
        }
    }
    if !has_trade_pages || manifest["summary"].is_null() {
        return Ok(false);
    }
    let summary_trades = manifest["summary"]["trades"]
        .as_u64()
        .ok_or("EXPORT_REPLAY_COUNT_MISMATCH")?;
    if manifest["total_trades"].as_u64() != Some(summary_trades) {
        return Err("EXPORT_REPLAY_COUNT_MISMATCH".into());
    }
    Ok(true)
}

pub(super) fn read_verified_result<T: DeserializeOwned>(
    store: &ResearchArtifactStore,
    artifact: &str,
) -> Result<T, String> {
    store
        .read_evidence_json(artifact)
        .map_err(artifact_read_error)
}

fn artifact_read_error(error: okx_research::ResearchError) -> String {
    match error {
        okx_research::ResearchError::ArtifactIdentityMismatch
        | okx_research::ResearchError::InvalidArtifactId
        | okx_research::ResearchError::StorageUnsafeEntry
        | okx_research::ResearchError::Serialization(_) => "ARTIFACT_CORRUPT".into(),
        okx_research::ResearchError::Io(ref source)
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            "ARTIFACT_CORRUPT".into()
        }
        other => other.to_string(),
    }
}

// Export preflight runs under the shared 256-MiB Research reservation, prior
// to any larger semantic replay. Bound each verified JSON allocation before
// parsing; the full immutable SHA digest is still checked by the store.
const MAX_EXPORT_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
pub(super) fn read_bounded_evidence<T: DeserializeOwned>(
    store: &ResearchArtifactStore,
    artifact: &ArtifactId,
) -> Result<T, String> {
    let bytes = bounded_evidence_bytes(store, artifact)?;
    serde_json::from_slice(&bytes).map_err(|_| "ARTIFACT_CORRUPT".into())
}

/// Admission of a caller-selected analytical source is distinct from reading
/// a child of already verified evidence. Absence does not prove retention.
pub(super) fn read_analytical_source<T: DeserializeOwned>(
    store: &ResearchArtifactStore,
    artifact: &ArtifactId,
) -> Result<T, String> {
    let bytes = evidence_bytes(store, artifact, true)?;
    serde_json::from_slice(&bytes).map_err(|_| "ARTIFACT_CORRUPT".into())
}

pub(super) fn bounded_evidence_bytes(
    store: &ResearchArtifactStore,
    artifact: &ArtifactId,
) -> Result<Vec<u8>, String> {
    evidence_bytes(store, artifact, false)
}

fn evidence_bytes(
    store: &ResearchArtifactStore,
    artifact: &ArtifactId,
    source_admission: bool,
) -> Result<Vec<u8>, String> {
    store
        .read_evidence_bounded(artifact, MAX_EXPORT_MANIFEST_BYTES)
        .map_err(|error| match error {
            okx_research::ResearchError::ArtifactReadLimit => "RESULT_MANIFEST_TOO_LARGE".into(),
            okx_research::ResearchError::Io(ref source)
                if source_admission && source.kind() == std::io::ErrorKind::NotFound =>
            {
                "ANALYTICAL_SOURCE_UNAVAILABLE".into()
            }
            other => artifact_read_error(other),
        })
}

// Inspect only routing fields. Large rows, graphs and pages are skipped by
// serde, not allocated as a second generic JSON document.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct ResultHeader {
    #[serde(default, deserialize_with = "present")]
    kind: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    schema: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    result_artifact: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    trade_pages: Option<serde::de::IgnoredAny>,
    #[serde(default, deserialize_with = "present")]
    row_pages: Option<serde::de::IgnoredAny>,
    #[serde(default, deserialize_with = "present")]
    instruments: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    total_rows: Option<Value>,
}

/// Closed owner result routes. Unknown tags must never fall through to
/// replay, even when a foreign manifest also declares trade or row pages.
/// Specialized projectors retain their own versioned schema validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResultKind {
    Replay,
    Wrapper,
    Market,
    MarketPages,
    PinnedDataset,
    Benchmark,
    DatedSource,
    GraphGrid,
    GraphGridProof,
    GraphGridCostStress,
    GraphGridOosCostStress,
    GraphGridOosTemporalAttribution,
    GraphGridOosMultiPeriodRobustness,
    GraphGridAnchorTransfer,
    EventStudy,
    MultivariateStudy,
    HypothesisStudy,
    HypothesisFamily,
    BasketBacktest,
    LinearBacktest,
    MixedBacktest,
    DatedBacktest,
    JointSeries,
    JointGraph,
    PortfolioBacktest,
    JointGatePortfolioBacktest,
    PortfolioValidation,
    PortfolioAnchorTransfer,
    PairReturnResidual,
    PairReturnWalkForward,
    PairReturnSensitivity,
    PairReturnLaggedOls,
    Batch,
}

impl ResultKind {
    #[cfg(test)]
    fn from_manifest(manifest: &Value) -> Result<Self, String> {
        if !manifest.is_object() {
            return Err("RESULT_MANIFEST_INVALID".into());
        }
        let header: ResultHeader =
            serde_json::from_value(manifest.clone()).map_err(|_| "RESULT_MANIFEST_INVALID")?;
        Self::from_header(&header)
    }

    fn from_header(header: &ResultHeader) -> Result<Self, String> {
        let kind = match header.kind.as_ref() {
            Some(Value::String(kind)) => match kind.as_str() {
                "research_wrapper" => Self::Wrapper,
                "market" => Self::Market,
                "market_pages" => Self::MarketPages,
                "pinned_dataset" => Self::PinnedDataset,
                "k9_native_benchmark" => Self::Benchmark,
                "dated_source" => Self::DatedSource,
                "graph_grid" => Self::GraphGrid,
                "graph_grid_proof" => Self::GraphGridProof,
                "graph_grid_cost_stress" => Self::GraphGridCostStress,
                "graph_grid_oos_cost_stress" => Self::GraphGridOosCostStress,
                "graph_grid_oos_temporal_attribution" => Self::GraphGridOosTemporalAttribution,
                "graph_grid_oos_multi_period_robustness" => Self::GraphGridOosMultiPeriodRobustness,
                "graph_grid_anchor_transfer" => Self::GraphGridAnchorTransfer,
                "event_study" => Self::EventStudy,
                "multivariate_study" => Self::MultivariateStudy,
                "hypothesis_study" => Self::HypothesisStudy,
                "hypothesis_family" => Self::HypothesisFamily,
                "basket_backtest" => Self::BasketBacktest,
                "linear_backtest" => Self::LinearBacktest,
                "mixed_backtest" => Self::MixedBacktest,
                "dated_backtest" => Self::DatedBacktest,
                "joint_series" => Self::JointSeries,
                "joint_graph" => Self::JointGraph,
                "portfolio_backtest" => Self::PortfolioBacktest,
                "joint_gate_portfolio_backtest" => Self::JointGatePortfolioBacktest,
                "portfolio_validation" => Self::PortfolioValidation,
                "portfolio_anchor_transfer" => Self::PortfolioAnchorTransfer,
                "pair_return_residual" => Self::PairReturnResidual,
                "pair_return_walk_forward" => Self::PairReturnWalkForward,
                "pair_return_sensitivity" => Self::PairReturnSensitivity,
                "pair_return_lagged_ols" => Self::PairReturnLaggedOls,
                "research_batch" => Self::Batch,
                _ => return Err("RESULT_KIND_UNSUPPORTED".into()),
            },
            Some(_) => return Err("RESULT_KIND_UNSUPPORTED".into()),
            None if header.result_artifact.as_ref().is_some() => Self::Wrapper,
            None if header.trade_pages.as_ref().is_some() => Self::Replay,
            None => return Err("RESULT_MANIFEST_INVALID".into()),
        };
        // A wrapper is only a single immutable reference, never an
        // alternative route for a tagged result or a replay with pages.
        if matches!(kind, Self::Wrapper | Self::Market) {
            if header.trade_pages.as_ref().is_some()
                || header.row_pages.as_ref().is_some()
                || header.instruments.as_ref().is_some()
                || header
                    .result_artifact
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_none()
            {
                return Err("RESULT_MANIFEST_INVALID".into());
            }
        } else if header.result_artifact.as_ref().is_some() {
            return Err("RESULT_MANIFEST_INVALID".into());
        }
        if kind == Self::Replay
            && (header.row_pages.as_ref().is_some() || header.instruments.as_ref().is_some())
        {
            return Err("RESULT_MANIFEST_INVALID".into());
        }
        if matches!(kind, Self::Market | Self::MarketPages)
            && header.schema.as_ref().and_then(Value::as_str)
                != Some(super::market::MARKET_RESULT_SCHEMA)
        {
            return Err("MARKET_RESULT_SCHEMA_UNSUPPORTED".into());
        }
        if kind == Self::MarketPages
            && (header.row_pages.is_none()
                || header.total_rows.as_ref().and_then(Value::as_u64).is_none()
                || header.trade_pages.as_ref().is_some()
                || header.instruments.as_ref().is_some())
        {
            return Err("RESULT_MANIFEST_INVALID".into());
        }
        if kind == Self::Batch
            && (header.schema.as_ref().and_then(Value::as_str) != Some("okx.research.batch/518.1")
                || header.instruments.is_none()
                || header.trade_pages.as_ref().is_some())
        {
            return Err("RESULT_MANIFEST_INVALID".into());
        }
        Ok(kind)
    }

    fn export_mib(self) -> u32 {
        match self {
            Self::PortfolioAnchorTransfer => 3072,
            Self::PortfolioValidation => 2304,
            Self::MultivariateStudy | Self::HypothesisStudy => 512,
            Self::HypothesisFamily => super::budget::MEMORY_TOTAL_MIB,
            Self::BasketBacktest
            | Self::LinearBacktest
            | Self::MixedBacktest
            | Self::DatedBacktest => 2048,
            _ => 256,
        }
    }
}

pub(super) enum ResultBody {
    Replay(Box<ReplayManifest>),
    Batch(Box<BatchManifest>),
    PinnedDataset(Box<pin_dataset::PinResult>),
    Benchmark(Box<benchmark::BenchmarkRoot>),
    DatedSource(Box<super::dated_sources::SourceRoot>),
    MarketPages(Box<MarketPages>),
    GraphGrid(Box<GraphGridManifest>),
    GraphGridProof(Box<graph_grid_proof::ProofRoot>),
    GraphGridCostStress(Box<graph_grid_cost_stress::CostStressRoot>),
    GraphGridOosCostStress(Box<graph_grid_oos_cost_stress::OosStressRoot>),
    GraphGridOosTemporalAttribution(Box<graph_grid_oos_temporal_attribution::TemporalRoot>),
    GraphGridOosMultiPeriodRobustness(Box<graph_grid_oos_multi_period_robustness::MultiPeriodRoot>),
    GraphGridAnchorTransfer(Box<graph_grid_anchor_transfer::AnchorTransferRoot>),
    EventStudy(Box<event_study::EventStudyRoot>),
    MultivariateStudy(Box<multivariate::MultivariateRoot>),
    HypothesisStudy(Box<hypothesis::HypothesisRoot>),
    NumericHypothesis(Box<hypothesis::numeric::NumericRoot>),
    HypothesisFamily(Box<hypothesis::FamilyRoot>),
    BasketBacktest(Box<basket_backtest::BasketRoot>),
    LinearBacktest(Box<linear_backtest::LinearRoot>),
    MixedBacktest(Box<linear_backtest::MixedRoot>),
    DatedBacktest(Box<super::dated_backtest::DatedRoot>),
    JointSeries(Box<JointSeriesManifest>),
    JointGraph(Box<JointGraphManifest>),
    Portfolio(Box<PortfolioRoot>),
    PortfolioTransfer(Box<TransferRoot>),
    PortfolioValidation(Box<ValidationRoot>),
    PairResidual(Box<ResidualRoot>),
    PairLagged(Box<LaggedRoot>),
    PairWalkForward(Box<WalkForwardRoot>),
    PairSensitivity(Box<SensitivityRoot>),
    Link {
        kind: ResultKind,
        target: ArtifactId,
    },
}

impl ResultBody {
    fn kind(&self) -> ResultKind {
        match self {
            Self::Replay(_) => ResultKind::Replay,
            Self::Batch(_) => ResultKind::Batch,
            Self::PinnedDataset(_) => ResultKind::PinnedDataset,
            Self::Benchmark(_) => ResultKind::Benchmark,
            Self::DatedSource(_) => ResultKind::DatedSource,
            Self::MarketPages(_) => ResultKind::MarketPages,
            Self::GraphGrid(_) => ResultKind::GraphGrid,
            Self::GraphGridProof(_) => ResultKind::GraphGridProof,
            Self::GraphGridCostStress(_) => ResultKind::GraphGridCostStress,
            Self::GraphGridOosCostStress(_) => ResultKind::GraphGridOosCostStress,
            Self::GraphGridOosTemporalAttribution(_) => ResultKind::GraphGridOosTemporalAttribution,
            Self::GraphGridOosMultiPeriodRobustness(_) => {
                ResultKind::GraphGridOosMultiPeriodRobustness
            }
            Self::GraphGridAnchorTransfer(_) => ResultKind::GraphGridAnchorTransfer,
            Self::EventStudy(_) => ResultKind::EventStudy,
            Self::MultivariateStudy(_) => ResultKind::MultivariateStudy,
            Self::HypothesisStudy(_) | Self::NumericHypothesis(_) => ResultKind::HypothesisStudy,
            Self::HypothesisFamily(_) => ResultKind::HypothesisFamily,
            Self::BasketBacktest(_) => ResultKind::BasketBacktest,
            Self::LinearBacktest(_) => ResultKind::LinearBacktest,
            Self::MixedBacktest(_) => ResultKind::MixedBacktest,
            Self::DatedBacktest(_) => ResultKind::DatedBacktest,
            Self::JointSeries(_) => ResultKind::JointSeries,
            Self::JointGraph(_) => ResultKind::JointGraph,
            Self::Portfolio(root) => match root.kind {
                PortfolioKind::PortfolioBacktest => ResultKind::PortfolioBacktest,
                PortfolioKind::JointGatePortfolioBacktest => ResultKind::JointGatePortfolioBacktest,
            },
            Self::PortfolioTransfer(_) => ResultKind::PortfolioAnchorTransfer,
            Self::PortfolioValidation(_) => ResultKind::PortfolioValidation,
            Self::PairResidual(_) => ResultKind::PairReturnResidual,
            Self::PairLagged(_) => ResultKind::PairReturnLaggedOls,
            Self::PairWalkForward(_) => ResultKind::PairReturnWalkForward,
            Self::PairSensitivity(_) => ResultKind::PairReturnSensitivity,
            Self::Link { kind, .. } => *kind,
        }
    }
}

pub(super) fn read_result_document(
    store: &ResearchArtifactStore,
    artifact: &str,
) -> Result<ResultBody, String> {
    let id = ArtifactId::try_from(artifact).map_err(artifact_read_error)?;
    let bytes = bounded_evidence_bytes(store, &id)?;
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err("RESULT_MANIFEST_INVALID".into());
    }
    let header: ResultHeader = serde_json::from_slice(&bytes).map_err(|_| "ARTIFACT_CORRUPT")?;
    let kind = ResultKind::from_header(&header)?;
    match kind {
        ResultKind::Replay => {
            let replay = serde_json::from_slice(&bytes).map_err(|_| "RESULT_MANIFEST_INVALID")?;
            Ok(ResultBody::Replay(Box::new(replay)))
        }
        ResultKind::Batch => {
            let batch: BatchManifest =
                serde_json::from_slice(&bytes).map_err(|_| "RESULT_MANIFEST_INVALID")?;
            batch.validate()?;
            Ok(ResultBody::Batch(Box::new(batch)))
        }
        ResultKind::Benchmark => {
            let root: benchmark::BenchmarkRoot =
                serde_json::from_slice(&bytes).map_err(|_| "BENCHMARK_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::Benchmark(Box::new(root)))
        }
        ResultKind::DatedSource => {
            let root: super::dated_sources::SourceRoot =
                serde_json::from_slice(&bytes).map_err(|_| "FUTURES_SOURCE_RESULT_INVALID")?;
            root.validate(store)?;
            Ok(ResultBody::DatedSource(Box::new(root)))
        }
        ResultKind::PinnedDataset => {
            let root: pin_dataset::PinResult =
                serde_json::from_slice(&bytes).map_err(|_| "PIN_DATASET_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::PinnedDataset(Box::new(root)))
        }
        ResultKind::GraphGrid => {
            let grid: GraphGridManifest =
                serde_json::from_slice(&bytes).map_err(|_| "GRAPH_GRID_MANIFEST_INVALID")?;
            grid.validate()?;
            Ok(ResultBody::GraphGrid(Box::new(grid)))
        }
        ResultKind::GraphGridProof => {
            let root: graph_grid_proof::ProofRoot =
                serde_json::from_slice(&bytes).map_err(|_| "GRAPH_GRID_PROOF_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::GraphGridProof(Box::new(root)))
        }
        ResultKind::GraphGridCostStress => {
            let root: graph_grid_cost_stress::CostStressRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "GRAPH_GRID_COST_STRESS_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::GraphGridCostStress(Box::new(root)))
        }
        ResultKind::GraphGridOosCostStress => {
            let root: graph_grid_oos_cost_stress::OosStressRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "GRAPH_GRID_OOS_COST_STRESS_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::GraphGridOosCostStress(Box::new(root)))
        }
        ResultKind::GraphGridOosTemporalAttribution => {
            let root: graph_grid_oos_temporal_attribution::TemporalRoot =
                serde_json::from_slice(&bytes)
                    .map_err(|_| "GRAPH_GRID_OOS_TEMPORAL_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::GraphGridOosTemporalAttribution(Box::new(root)))
        }
        ResultKind::GraphGridOosMultiPeriodRobustness => {
            let root: graph_grid_oos_multi_period_robustness::MultiPeriodRoot =
                serde_json::from_slice(&bytes)
                    .map_err(|_| "GRAPH_GRID_OOS_MULTI_PERIOD_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::GraphGridOosMultiPeriodRobustness(Box::new(
                root,
            )))
        }
        ResultKind::GraphGridAnchorTransfer => {
            let root: graph_grid_anchor_transfer::AnchorTransferRoot =
                serde_json::from_slice(&bytes)
                    .map_err(|_| "GRAPH_GRID_ANCHOR_TRANSFER_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::GraphGridAnchorTransfer(Box::new(root)))
        }
        ResultKind::EventStudy => {
            let root: event_study::EventStudyRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "EVENT_STUDY_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::EventStudy(Box::new(root)))
        }
        ResultKind::MultivariateStudy => {
            let root: multivariate::MultivariateRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "MULTIVARIATE_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::MultivariateStudy(Box::new(root)))
        }
        ResultKind::DatedBacktest => {
            let root: super::dated_backtest::DatedRoot =
                serde_json::from_slice(&bytes).map_err(|_| "DATED_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::DatedBacktest(Box::new(root)))
        }
        ResultKind::MixedBacktest => {
            let root: linear_backtest::MixedRoot =
                serde_json::from_slice(&bytes).map_err(|_| "MIXED_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::MixedBacktest(Box::new(root)))
        }
        ResultKind::LinearBacktest => {
            let root: linear_backtest::LinearRoot =
                serde_json::from_slice(&bytes).map_err(|_| "LINEAR_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::LinearBacktest(Box::new(root)))
        }
        ResultKind::BasketBacktest => {
            let root: basket_backtest::BasketRoot =
                serde_json::from_slice(&bytes).map_err(|_| "BASKET_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::BasketBacktest(Box::new(root)))
        }
        ResultKind::HypothesisFamily => {
            if header.schema.as_ref().and_then(Value::as_str) != Some(hypothesis::FAMILY_SCHEMA) {
                return Err("HYPOTHESIS_FAMILY_RESULT_VERSION_UNSUPPORTED".into());
            }
            let root: hypothesis::FamilyRoot =
                serde_json::from_slice(&bytes).map_err(|_| "HYPOTHESIS_FAMILY_RESULT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::HypothesisFamily(Box::new(root)))
        }
        ResultKind::HypothesisStudy => {
            if header.schema.as_ref().and_then(Value::as_str) == Some(hypothesis::numeric::SCHEMA) {
                let root: hypothesis::numeric::NumericRoot = serde_json::from_slice(&bytes)
                    .map_err(|_| "HYPOTHESIS_NUMERIC_RESULT_INVALID")?;
                root.validate()?;
                return Ok(ResultBody::NumericHypothesis(Box::new(root)));
            }
            if header.schema.as_ref().and_then(Value::as_str) != Some(hypothesis::SCHEMA) {
                return Err("HYPOTHESIS_RESULT_VERSION_UNSUPPORTED".into());
            }
            let root: hypothesis::HypothesisRoot =
                serde_json::from_slice(&bytes).map_err(|_| "HYPOTHESIS_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::HypothesisStudy(Box::new(root)))
        }
        ResultKind::JointSeries => {
            let root: JointSeriesManifest =
                serde_json::from_slice(&bytes).map_err(|_| "JOINT_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::JointSeries(Box::new(root)))
        }
        ResultKind::JointGraph => {
            let root: JointGraphManifest = serde_json::from_slice(&bytes)
                .map_err(|_| "JOINT_GRAPH_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::JointGraph(Box::new(root)))
        }
        ResultKind::PortfolioBacktest | ResultKind::JointGatePortfolioBacktest => {
            let bad = if kind == ResultKind::PortfolioBacktest {
                "PORTFOLIO_RESULT_MANIFEST_INVALID"
            } else {
                "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID"
            };
            let root: PortfolioRoot = serde_json::from_slice(&bytes).map_err(|_| bad)?;
            root.validate()?;
            Ok(ResultBody::Portfolio(Box::new(root)))
        }
        ResultKind::PortfolioValidation => {
            let root: ValidationRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::PortfolioValidation(Box::new(root)))
        }
        ResultKind::PortfolioAnchorTransfer => {
            let root: TransferRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?;
            root.validate()?;
            Ok(ResultBody::PortfolioTransfer(Box::new(root)))
        }
        ResultKind::PairReturnResidual => {
            let root: ResidualRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "PAIR_RESIDUAL_RESULT_MANIFEST_INVALID")?;
            Ok(ResultBody::PairResidual(Box::new(root)))
        }
        ResultKind::PairReturnLaggedOls => {
            let root: LaggedRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "PAIR_LAGGED_RESULT_MANIFEST_INVALID")?;
            Ok(ResultBody::PairLagged(Box::new(root)))
        }
        ResultKind::PairReturnWalkForward => {
            let root: WalkForwardRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID")?;
            Ok(ResultBody::PairWalkForward(Box::new(root)))
        }
        ResultKind::PairReturnSensitivity => {
            let root: SensitivityRoot = serde_json::from_slice(&bytes)
                .map_err(|_| "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID")?;
            Ok(ResultBody::PairSensitivity(Box::new(root)))
        }
        ResultKind::Wrapper | ResultKind::Market => {
            let target = header
                .result_artifact
                .as_ref()
                .and_then(Value::as_str)
                .ok_or("RESULT_MANIFEST_INVALID")?;
            Ok(ResultBody::Link {
                kind,
                target: ArtifactId::try_from(target).map_err(artifact_read_error)?,
            })
        }
        ResultKind::MarketPages => {
            let root: MarketPages =
                serde_json::from_slice(&bytes).map_err(|_| "MARKET_ARTIFACT_INVALID")?;
            root.validate()?;
            Ok(ResultBody::MarketPages(Box::new(root)))
        }
    }
}

/// One bounded root resolution for both ordinary reads and Export admission.
/// Do not chase arbitrary links, nested wrappers or self-references.
fn read_result_root(
    store: &ResearchArtifactStore,
    root_id: &str,
) -> Result<(String, ResultBody), String> {
    let root = read_result_document(store, root_id)?;
    let ResultBody::Link { kind, target } = root else {
        return Ok((root_id.to_owned(), root));
    };
    if target.as_str() == root_id {
        return Err("RESULT_MANIFEST_INVALID".into());
    }
    let leaf = read_result_document(store, target.as_str())?;
    let leaf_kind = leaf.kind();
    if matches!(leaf_kind, ResultKind::Wrapper | ResultKind::Market)
        || (kind == ResultKind::Market && leaf_kind != ResultKind::MarketPages)
        || (kind == ResultKind::Wrapper && leaf_kind == ResultKind::MarketPages)
    {
        return Err("RESULT_MANIFEST_INVALID".into());
    }
    Ok((target.as_str().to_owned(), leaf))
}

pub(super) fn read_batch_leaf(
    store: &ResearchArtifactStore,
    batch: &BatchManifest,
    index: u64,
) -> Result<(String, Box<ReplayManifest>), String> {
    let id = batch_artifact(batch, index)?;
    let ResultBody::Replay(replay) = read_result_document(store, id.as_str())? else {
        return Err("RESULT_MANIFEST_INVALID".into());
    };
    let completed = batch
        .instruments
        .iter()
        .find(|row| row.index() as u64 == index)
        .and_then(BatchInstrument::completed)
        .ok_or("INSTRUMENT_RESULT_UNAVAILABLE")?;
    if replay.summary != completed.summary
        || replay.economic_audit.as_ref() != Some(&completed.economic_audit)
        || replay.dataset_hash != completed.dataset_hash
        || replay.grid != completed.grid
    {
        return Err("BATCH_LEAF_CONTENT_MISMATCH".into());
    }
    Ok((id.as_str().to_owned(), replay))
}

fn batch_artifact(batch: &BatchManifest, index: u64) -> Result<&ArtifactId, String> {
    batch
        .instruments
        .iter()
        .find(|row| row.index() as u64 == index)
        .ok_or("INVALID_CURSOR")?
        .completed()
        .map(|row| &row.artifact)
        .ok_or_else(|| "INSTRUMENT_RESULT_UNAVAILABLE".into())
}

/// One SQL job row, immutable root identity and its (optional) verified leaf.
/// This owned snapshot is prepared only after Export acquires Research's
/// existing shared heavy/RAM lease, then consumed in the same CPU task.
pub(super) struct PreparedResult {
    pub(super) job: jobs::Job,
    pub(super) root_id: String,
    pub(super) leaf_id: String,
    body: ResultBody,
    selected_instrument: Option<(u64, String, Box<ReplayManifest>)>,
    pub(super) export_mib: u32,
}

#[cfg(test)]
impl PreparedResult {
    pub(super) fn kind(&self) -> ResultKind {
        self.body.kind()
    }
}

// GraphGrid stores exactly eight compact variant rows per artifact. Unlike
// historical replay pages (capacity fifty), its offset and manifest shape
// require a dedicated paginator. No grid result can fall through into the
// ordinary trade-page or one-shot batch-summary presentation.
const GRAPH_GRID_MAX_RESPONSE_BYTES: usize = 10_240;

/// A derived Research operation may read only a native Grid v2 manifest.
/// Never accept an arbitrary specialist result or a wrapper as a grid.
pub(super) fn read_graph_grid_manifest(
    store: &ResearchArtifactStore,
    artifact: &str,
) -> Result<GraphGridManifest, String> {
    let id = ArtifactId::try_from(artifact).map_err(artifact_read_error)?;
    let manifest: GraphGridManifest = read_bounded_evidence(store, &id)?;
    manifest.validate()?;
    Ok(manifest)
}

/// Read each intersecting page exactly once. Validate every stored row in
/// those pages, including rows outside the requested window.
pub(super) fn graph_grid_rows(
    store: &ResearchArtifactStore,
    manifest: &GraphGridManifest,
    offset: usize,
    count: usize,
) -> Result<Vec<super::contracts::GraphGridRow>, String> {
    manifest.validate()?;
    let total = manifest.total_rows;
    let end = offset
        .checked_add(count)
        .filter(|end| *end <= total)
        .ok_or("RESULT_CURSOR_OUT_OF_RANGE")?;
    if count == 0 || offset >= total {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    let mut result = Vec::with_capacity(count);
    for page_index in offset / GRAPH_GRID_PAGE_CAPACITY..=(end - 1) / GRAPH_GRID_PAGE_CAPACITY {
        let start = page_index * GRAPH_GRID_PAGE_CAPACITY;
        let rows: Vec<super::contracts::GraphGridRow> =
            read_bounded_evidence(store, &manifest.row_pages[page_index])?;
        let expected = (total - start).min(GRAPH_GRID_PAGE_CAPACITY);
        if rows.len() != expected {
            return Err("GRAPH_GRID_ROW_PAGE_INVALID".into());
        }
        for (within, row) in rows.into_iter().enumerate() {
            row.validate()?;
            let index = start + within;
            if manifest.variant_artifacts[index] != row.result_id
                || manifest.dataset_hash != row.dataset_hash
            {
                return Err("GRAPH_GRID_ROW_REFERENCE_MISMATCH".into());
            }
            if (offset..end).contains(&index) {
                result.push(row);
            }
        }
    }
    Ok(result)
}

pub(super) fn graph_grid_row(
    store: &ResearchArtifactStore,
    manifest: &GraphGridManifest,
    index: usize,
) -> Result<super::contracts::GraphGridRow, String> {
    graph_grid_rows(store, manifest, index, 1)?
        .pop()
        .ok_or_else(|| "GRAPH_GRID_ROW_PAGE_INVALID".into())
}

#[derive(Serialize)]
struct GraphGridProjectedRow {
    #[serde(flatten)]
    row: super::contracts::GraphGridRow,
    #[serde(skip_serializing_if = "Option::is_none")]
    oos_comparison: Option<okx_research::graph_grid::GraphGridOosComparison>,
}

#[derive(Serialize)]
struct GraphGridMetadata<'a> {
    job_id: &'a str,
    artifact: &'a str,
    expires_at_ms: Option<u64>,
    summary: &'a super::contracts::GraphGridSummary,
    dataset_hash: &'a ArtifactId,
    experiment_artifact: &'a ArtifactId,
    selection: &'a super::contracts::GraphGridSelection,
    selection_artifact: &'a ArtifactId,
    semantic_reexecution_verified: bool,
    trading_authority: bool,
}

#[derive(Serialize)]
struct GraphGridExportIntegrity {
    quality: &'static str,
    checksums_verified: bool,
    row_references_verified: bool,
    referenced_replay_roots_verified: bool,
    variant_lineage_verified: bool,
    train_selection_lineage_verified: bool,
    source_manifest_verified: bool,
    train_selection_semantic_reexecution_verified: bool,
    train_selection_semantic_reexecution_reason_code: Option<&'static str>,
    semantic_reexecution_verified: bool,
    semantic_reexecution_variants_verified: usize,
    reason_code: Option<&'static str>,
    historical_publication_verified: bool,
    page_refs_sha256: String,
    variant_refs_sha256: String,
}

#[derive(Serialize)]
struct GraphGridExport<'a> {
    view: &'static str,
    schema: &'static str,
    job_id: &'a str,
    result_id: &'a str,
    expires_at_ms: Option<u64>,
    dataset_hash: &'a ArtifactId,
    dataset_artifact: &'a ArtifactId,
    experiment_artifact: &'a ArtifactId,
    selection_artifact: &'a ArtifactId,
    total_rows: usize,
    integrity: GraphGridExportIntegrity,
    read_data_via: [&'static str; 2],
    trading_authority: bool,
    side_effects: &'static str,
}

#[derive(Serialize)]
struct GraphGridPage<'a> {
    view: &'static str,
    metadata: &'a GraphGridMetadata<'a>,
    rows: &'a [GraphGridProjectedRow],
    returned_rows: usize,
    total_rows: usize,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct GraphGridPagePayload<'a> {
    metadata: &'a GraphGridMetadata<'a>,
    rows: &'a [GraphGridProjectedRow],
}

#[allow(clippy::too_many_arguments)]
fn graph_grid_page(
    store: &ResearchArtifactStore,
    job_id: &str,
    root: &str,
    expires_at_ms: Option<u64>,
    manifest: &GraphGridManifest,
    signed: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    manifest.validate()?;
    let total = manifest.total_rows;
    if matches!(view, ResearchResultView::Export) {
        if signed.is_some() {
            return Err("INVALID_CURSOR".into());
        }
        // Verify every bounded row, its declaration in the original typed
        // parameter grid, and the actual compiled graph and leaf experiment.
        // This is structural lineage, not 100 deep semantic reexecutions.
        for index in 0..total {
            graph_grid_lineage::verify_graph_grid_variant_lineage(store, manifest, index)?;
        }
        let train_selection_semantic_reexecution =
            super::graph_grid_selection::verify_grid_train_selection_semantics(store, manifest)?;
        let (train_selection_semantic_reexecution_verified, train_selection_reason) =
            match train_selection_semantic_reexecution {
                super::graph_grid_selection::TrainSelectionSemanticProof::Verified => (true, None),
                super::graph_grid_selection::TrainSelectionSemanticProof::NotPerformed(reason) => {
                    (false, Some(reason))
                }
            };
        let grid_proof = super::graph_grid_deep_proof::verify_grid_semantics(
            store,
            manifest,
            train_selection_semantic_reexecution,
        )?;
        let (grid_reexecution_verified, grid_reexecution_reason, grid_variants_reexecuted) =
            match grid_proof {
                super::graph_grid_deep_proof::GridSemanticProof::Verified {
                    variants_reexecuted,
                } => (true, None, variants_reexecuted),
                super::graph_grid_deep_proof::GridSemanticProof::NotPerformed(reason) => {
                    (false, Some(reason), 0)
                }
            };
        let exported = GraphGridExport {
            view: "export",
            schema: "okx.research.graph-grid-export/v1",
            job_id,
            result_id: root,
            expires_at_ms,
            dataset_hash: &manifest.dataset_hash,
            dataset_artifact: &manifest.dataset_artifact,
            experiment_artifact: &manifest.experiment_artifact,
            selection_artifact: &manifest.selection_artifact,
            total_rows: total,
            integrity: GraphGridExportIntegrity {
                quality: "partial",
                checksums_verified: true,
                row_references_verified: true,
                referenced_replay_roots_verified: true,
                variant_lineage_verified: true,
                train_selection_lineage_verified: true,
                source_manifest_verified: true,
                train_selection_semantic_reexecution_verified,
                train_selection_semantic_reexecution_reason_code: train_selection_reason,
                semantic_reexecution_verified: grid_reexecution_verified,
                semantic_reexecution_variants_verified: grid_variants_reexecuted,
                reason_code: grid_reexecution_reason,
                historical_publication_verified: false,
                page_refs_sha256: okx_research::canonical_sha256(&manifest.row_pages)
                    .map_err(|e| e.to_string())?,
                variant_refs_sha256: okx_research::canonical_sha256(&manifest.variant_artifacts)
                    .map_err(|e| e.to_string())?,
            },
            read_data_via: ["summary", "variants"],
            trading_authority: false,
            side_effects: "none",
        };
        return serialize_result_page(exported);
    }
    if !matches!(
        view,
        ResearchResultView::Summary | ResearchResultView::Variants
    ) {
        return Err("GRAPH_GRID_VIEW_UNAVAILABLE".into());
    }
    let offset = signed.map_or(0, |token| token.offset);
    if offset >= total {
        return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
    }
    // Verify the common train ranking once per page (not once per row), so a
    // 100-candidate grid remains bounded and the source-free view has O(N)
    // immutable metadata reads per request rather than O(N^2).
    let selection_report = if matches!(view, ResearchResultView::Variants) {
        Some(super::graph_grid_selection::verify_grid_train_selection(
            store, manifest,
        )?)
    } else {
        None
    };
    // A page contains at most eight rows; overlong rows shrink the response
    // before issuing a signed cursor. No source or leaf execution happens.
    let mut rows = Vec::new();
    let count = usize::from(limit)
        .min(GRAPH_GRID_PAGE_CAPACITY)
        .min(total - offset);
    for (within, row) in graph_grid_rows(store, manifest, offset, count)?
        .into_iter()
        .enumerate()
    {
        let index = offset + within;
        // A descriptive comparison of already recorded, SHA-bound scores.
        // The common train score is from the train-only selection report, not
        // the variant-specific warmup window in row.train.summary. No result
        // artifact is rewritten and no heavy replay runs on this paged route.
        let comparison = selection_report
            .as_ref()
            .map(|report| {
                super::graph_grid_oos_diagnostics::describe_grid_row(
                    store, manifest, index, &row, report,
                )
            })
            .transpose()?;
        rows.push(GraphGridProjectedRow {
            row,
            oos_comparison: comparison,
        });
    }
    let metadata = GraphGridMetadata {
        job_id,
        artifact: root,
        expires_at_ms,
        summary: &manifest.summary,
        dataset_hash: &manifest.dataset_hash,
        experiment_artifact: &manifest.experiment_artifact,
        selection: &manifest.summary.selection,
        selection_artifact: &manifest.selection_artifact,
        semantic_reexecution_verified: false,
        trading_authority: false,
    };
    let size = |rows: &[GraphGridProjectedRow]| -> Result<usize, String> {
        serde_json::to_vec(&GraphGridPagePayload {
            metadata: &metadata,
            rows,
        })
        .map(|bytes| bytes.len())
        .map_err(|e| e.to_string())
    };
    while rows.len() > 1 && size(&rows)? > 7_500 {
        rows.pop();
    }
    if rows.len() == 1 && size(&rows)? > 7_500 {
        return Err("RESULT_ROW_TOO_LARGE".into());
    }
    let next_cursor = if offset + rows.len() < total {
        Some(
            cursor::Cursor::new(job_id, root, root, view, offset + rows.len(), None)
                .encode(signing_key)?,
        )
    } else {
        None
    };
    let response = GraphGridPage {
        view: if matches!(view, ResearchResultView::Summary) {
            "summary"
        } else {
            "variants"
        },
        metadata: &metadata,
        rows: &rows,
        returned_rows: rows.len(),
        total_rows: total,
        next_cursor,
    };
    let response = serialize_result_page(response)?;
    if serde_json::to_vec(&response)
        .map_err(|e| e.to_string())?
        .len()
        > GRAPH_GRID_MAX_RESPONSE_BYTES
    {
        return Err("GRAPH_GRID_RESPONSE_LIMIT".into());
    }
    Ok(response)
}
/// Traverse all immutable pages, checking SHA and exact count without
/// materializing the complete result. Row export uses the paged result view.
#[cfg(test)]
fn verify_export_pages(
    store: &ResearchArtifactStore,
    manifest: &Value,
    refs_key: &str,
    count_key: &str,
    capacity: usize,
) -> Result<Option<PageProof>, String> {
    let Some(ids) = manifest.get(refs_key) else {
        return Ok(None);
    };
    let pages = ids.as_array().ok_or("EXPORT_MANIFEST_INVALID")?;
    let declared = manifest
        .get(count_key)
        .and_then(Value::as_u64)
        .ok_or("EXPORT_MANIFEST_INVALID")?;
    if pages.len() as u64 != declared.div_ceil(capacity as u64) {
        return Err("EXPORT_ROW_COUNT_MISMATCH".into());
    }
    let mut count = 0u64;
    for (index, reference) in pages.iter().enumerate() {
        let id = reference.as_str().ok_or("EXPORT_MANIFEST_INVALID")?;
        let id = ArtifactId::try_from(id).map_err(artifact_read_error)?;
        let rows: Vec<serde::de::IgnoredAny> = read_bounded_evidence(store, &id)?;
        if rows.is_empty()
            || rows.len() > capacity
            || (index + 1 < pages.len() && rows.len() != capacity)
        {
            return Err("EXPORT_PAGE_SIZE_INVALID".into());
        }
        count = count
            .checked_add(rows.len() as u64)
            .ok_or("EXPORT_ROW_COUNT_MISMATCH")?;
        if count > declared {
            return Err("EXPORT_ROW_COUNT_MISMATCH".into());
        }
    }
    if count != declared {
        return Err("EXPORT_ROW_COUNT_MISMATCH".into());
    }
    Ok(Some(PageProof {
        rows: count,
        pages: pages.len(),
        page_refs_sha256: okx_research::canonical_sha256(ids).map_err(|e| e.to_string())?,
    }))
}

/// Semantic replay has already read and compared every typed output page.
/// For a budget-skipped replay, stream the same typed pages without retaining
/// rows. No separate untyped page pass follows a successful replay.
fn replay_page_proof<T: DeserializeOwned>(
    store: &ResearchArtifactStore,
    refs: &[ArtifactId],
    expected: usize,
    capacity: usize,
    reexecution_verified: bool,
) -> Result<PageProof, String> {
    replay_page_proof_checked::<T>(
        store,
        refs,
        expected,
        capacity,
        reexecution_verified,
        |_| Ok(()),
    )
}

fn replay_page_proof_checked<T: DeserializeOwned>(
    store: &ResearchArtifactStore,
    refs: &[ArtifactId],
    expected: usize,
    capacity: usize,
    reexecution_verified: bool,
    validate: impl Fn(&T) -> Result<(), String>,
) -> Result<PageProof, String> {
    if refs.len() != expected.div_ceil(capacity) {
        return Err("EXPORT_ROW_COUNT_MISMATCH".into());
    }
    if !reexecution_verified {
        let mut count = 0usize;
        for id in refs {
            let rows: Vec<T> = read_bounded_evidence(store, id)?;
            let remaining = expected.saturating_sub(count);
            if rows.len() != remaining.min(capacity) || rows.is_empty() {
                return Err("EXPORT_PAGE_SIZE_INVALID".into());
            }
            for row in &rows {
                validate(row)?;
            }
            count += rows.len();
        }
        if count != expected {
            return Err("EXPORT_ROW_COUNT_MISMATCH".into());
        }
    }
    Ok(PageProof {
        rows: expected as u64,
        pages: refs.len(),
        page_refs_sha256: okx_research::canonical_sha256(&refs).map_err(|e| e.to_string())?,
    })
}

/// The catalog, not the result producer, says whether an authored recipe is
/// mandatory. A new valid SHA alone cannot silently downgrade a named job
/// into a legacy flat experiment or substitute an equivalent named recipe.
pub(super) fn require_grid_lineage(
    store: &ResearchArtifactStore,
    job: &jobs::Job,
    root: &GraphGridManifest,
) -> Result<(), String> {
    let Some(lineage) = &job.named_lineage else {
        return Ok(());
    };
    let missing = || "NAMED_HISTORICAL_LINEAGE_MISSING".to_owned();
    if lineage.kind != jobs::NamedHistoricalKind::GraphGrid {
        return Err(missing());
    }
    let input: super::contracts::GraphGridInputs =
        read_bounded_evidence(store, &root.experiment_artifact)?;
    lineage.verify(input.named_grid_recipe.as_ref().ok_or_else(missing)?)
}

#[cfg(test)]
pub(super) fn require_named_lineage(
    store: &ResearchArtifactStore,
    job: &jobs::Job,
    root: &Value,
) -> Result<(), String> {
    use super::contracts::{ExperimentInputs, GraphGridInputs};
    use jobs::NamedHistoricalKind as Kind;
    use okx_research_protocol::named_historical::PinnedNamedPortfolioSpec;
    let Some(lineage) = &job.named_lineage else {
        return Ok(());
    };
    let missing = || "NAMED_HISTORICAL_LINEAGE_MISSING".to_owned();
    match lineage.kind {
        Kind::GraphBacktest | Kind::GraphGrid => {
            let id = root["experiment_artifact"].as_str().ok_or_else(missing)?;
            let id = ArtifactId::try_from(id).map_err(|_| missing())?;
            if lineage.kind == Kind::GraphGrid {
                if root["kind"] != "graph_grid" {
                    return Err(missing());
                }
                let input: GraphGridInputs = read_bounded_evidence(store, &id)?;
                lineage.verify(input.named_grid_recipe.as_ref().ok_or_else(missing)?)
            } else {
                if !root["graph_oos"].is_object() {
                    return Err(missing());
                }
                let input: ExperimentInputs = read_bounded_evidence(store, &id)?;
                let evidence = input.named_graph_evidence.as_ref().ok_or_else(missing)?;
                if evidence.schema != super::named_graph::PinnedNamedGraphBacktestEvidence::SCHEMA {
                    return Err(missing());
                }
                lineage.verify(&evidence.request)
            }
        }
        Kind::PortfolioBacktest => {
            if root["kind"] != "portfolio_backtest"
                || root["named_portfolio_evidence"]["schema"]
                    != "okx.research.pinned-named-portfolio/v1"
            {
                return Err(missing());
            }
            let recipe: PinnedNamedPortfolioSpec =
                serde_json::from_value(root["named_portfolio_evidence"]["request"].clone())
                    .map_err(|_| missing())?;
            lineage.verify(&recipe)
        }
    }
}

#[cfg(test)]
pub(super) fn verify_export_manifest(
    store: &ResearchArtifactStore,
    manifest: &Value,
) -> Result<Value, String> {
    serialize_result_page(verify_export_integrity(store, manifest)?)
}

#[cfg(test)]
pub(super) fn verify_export_integrity(
    store: &ResearchArtifactStore,
    manifest: &Value,
) -> Result<ExportIntegrity, String> {
    if manifest
        .get("experiment_artifact")
        .is_some_and(|value| !value.is_null())
    {
        // This entry point is used by existing Decision evidence projection.
        // Result readback passes the already decoded native manifest directly.
        let id = manifest["experiment_artifact"]
            .as_str()
            .ok_or("EXPORT_MANIFEST_INVALID")?;
        ArtifactId::try_from(id).map_err(artifact_read_error)?;
        let replay: ReplayManifest =
            serde_json::from_value(manifest.clone()).map_err(|_| "EXPORT_REEXECUTION_MISMATCH")?;
        return verify_native_replay(store, &replay);
    }
    let trades = verify_export_pages(store, manifest, "trade_pages", "total_trades", 50)?;
    let rows = verify_export_pages(store, manifest, "row_pages", "total_rows", 50)?;
    let equity = verify_export_pages(
        store,
        manifest,
        "equity_curve_pages",
        "total_equity_points",
        4096,
    )?;
    let reconciled = verify_replay_manifest_links(None, manifest, trades.is_some())?;
    finish_export_integrity(
        None,
        result_reexecution::ReexecutionProof::missing_inputs(),
        reconciled,
        trades,
        rows,
        equity,
    )
}

fn verify_native_replay(
    store: &ResearchArtifactStore,
    replay: &ReplayManifest,
) -> Result<ExportIntegrity, String> {
    let input = replay
        .experiment_artifact
        .as_ref()
        .map(|id| read_bounded_evidence::<ExperimentInputs>(store, id))
        .transpose()?;
    verify_replay_with_input(store, replay, input.as_ref())
}

// The input is the typed decode of replay.experiment_artifact from the same
// verified snapshot. Callers must never substitute an unrelated experiment.
pub(super) fn verify_replay_with_input(
    store: &ResearchArtifactStore,
    replay: &ReplayManifest,
    input: Option<&ExperimentInputs>,
) -> Result<ExportIntegrity, String> {
    verify_replay_with_budget(
        store,
        replay,
        input,
        result_reexecution::ReplayProofBudget::SYNCHRONOUS,
        &|| false,
    )
}

pub(super) fn verify_replay_with_budget(
    store: &ResearchArtifactStore,
    replay: &ReplayManifest,
    input: Option<&ExperimentInputs>,
    budget: result_reexecution::ReplayProofBudget,
    cancelled: &impl Fn() -> bool,
) -> Result<ExportIntegrity, String> {
    if cancelled() {
        return Err("CANCELLED".into());
    }
    if replay.total_trades != replay.summary.trades {
        return Err("EXPORT_REPLAY_COUNT_MISMATCH".into());
    }
    let (experiment, reexecution, reconciled, trades, rows, equity) =
        match (replay.experiment_artifact.as_ref(), input) {
            (Some(experiment_id), Some(inputs)) => {
                if replay.dataset_artifact != inputs.dataset_artifact
                    || replay.code_version != inputs.code_version
                {
                    return Err("EXPERIMENT_PROVENANCE_MISMATCH".into());
                }
                let captures = experiment_sources::verify_experiment_captures(store, inputs)?;
                let graph = inputs.graph_spec.as_ref().map(|spec| &spec.graph);
                if replay.graph_signal.as_ref() != graph
                    || replay.graph_oos.as_ref().map(|oos| &oos.policy)
                        != inputs.graph_oos_policy.as_ref()
                    || replay.grid.is_some() != inputs.selection_policy.is_some()
                {
                    return Err("EXPORT_REPLAY_REFERENCE_MISMATCH".into());
                }
                if replay.total_trades != replay.summary.trades {
                    return Err("EXPORT_REPLAY_COUNT_MISMATCH".into());
                }
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                let plan = result_reexecution::plan(inputs, replay, budget)?;
                let collect = matches!(&plan, result_reexecution::ReexecutionPlan::Run { .. });
                let (dataset, bars, pinned) = experiment_sources::verify_experiment_dataset(
                    store,
                    inputs,
                    Some(&replay.dataset_hash),
                    captures.observed_rates.as_deref(),
                    collect,
                )?;
                let reexecution = match plan {
                    result_reexecution::ReexecutionPlan::Skip(proof) => proof,
                    result_reexecution::ReexecutionPlan::Run { work } => {
                        result_reexecution::verify(
                            store,
                            inputs,
                            replay,
                            bars.as_deref().ok_or("EXPORT_REEXECUTION_MISMATCH")?,
                            pinned.as_ref(),
                            work,
                            cancelled,
                        )?
                    }
                };
                let trades = replay_page_proof::<okx_research::strategy_registry::Trade>(
                    store,
                    &replay.trade_pages,
                    replay.total_trades,
                    50,
                    reexecution.verified(),
                )?;
                let equity = replay_page_proof::<(u64, f64)>(
                    store,
                    &replay.equity_curve_pages,
                    replay.total_equity_points,
                    4096,
                    reexecution.verified(),
                )?;
                (
                    Some(ExperimentProof {
                        artifact: experiment_id.clone(),
                        checksum_verified: true,
                        references_match: true,
                        reference_capture_verified: captures.reference_capture_verified,
                        funding_replay_attribution_verified: captures.observed_rates.is_some(),
                        operation_revisions: inputs.operation_revisions.clone(),
                        dataset,
                        funding_capture: captures.funding,
                    }),
                    reexecution,
                    true,
                    Some(trades),
                    None,
                    Some(equity),
                )
            }
            (None, None) => (
                None,
                result_reexecution::ReexecutionProof::missing_inputs(),
                true,
                Some(replay_page_proof::<replay::Trade>(
                    store,
                    &replay.trade_pages,
                    replay.total_trades,
                    50,
                    false,
                )?),
                None,
                Some(replay_page_proof::<(u64, f64)>(
                    store,
                    &replay.equity_curve_pages,
                    replay.total_equity_points,
                    4096,
                    false,
                )?),
            ),
            _ => return Err("EXPERIMENT_PROVENANCE_MISMATCH".into()),
        };
    if cancelled() {
        return Err("CANCELLED".into());
    }
    finish_export_integrity(experiment, reexecution, reconciled, trades, rows, equity)
}

fn finish_export_integrity(
    experiment: Option<ExperimentProof>,
    reexecution: result_reexecution::ReexecutionProof,
    summary_trades_reconciled: bool,
    trades: Option<PageProof>,
    rows: Option<PageProof>,
    equity: Option<PageProof>,
) -> Result<ExportIntegrity, String> {
    if trades.is_none() && rows.is_none() {
        return Err("EXPORT_MANIFEST_INVALID".into());
    }
    let dataset_verified = experiment.as_ref().is_some_and(|e| e.dataset.verified());
    let funding_verified = experiment
        .as_ref()
        .is_some_and(|e| e.funding_capture.verified());
    let sources_verified = dataset_verified && funding_verified;
    let reexecution_verified = reexecution.verified();
    let complete = sources_verified && reexecution_verified && summary_trades_reconciled;
    let quality = if complete {
        ExportIntegrityQuality::Complete
    } else {
        ExportIntegrityQuality::Partial
    };
    let scope = if complete {
        ExportEvidenceScope::SourcesAndReplaySemantics
    } else if sources_verified {
        ExportEvidenceScope::ReplaySources
    } else {
        ExportEvidenceScope::PartialSources
    };
    Ok(ExportIntegrity {
        quality,
        evidence_scope: scope,
        counts_verified: true,
        checksums_verified: true,
        dataset_verified,
        funding_capture_verified: funding_verified,
        sources_verified,
        summary_trades_reconciled,
        semantic_reexecution_verified: reexecution_verified,
        trades,
        rows,
        equity,
        experiment,
        reexecution,
    })
}

impl AnalyticsService {
    /// Resolve the catalog row and the immutable root/leaf exactly once for an
    /// admitted Export. Replaying an expensive kind must not query the same
    /// job or decode the same SHA manifest again after choosing its RAM gate.
    pub(super) fn prepare_result(
        &self,
        job_id: &str,
        view: ResearchResultView,
        cursor: Option<&str>,
    ) -> Result<PreparedResult, String> {
        let job = self.jobs.get(job_id)?;
        if let Some(reason) = jobs::ResultRetirement::public_reason(job.error.as_deref()) {
            return Err(reason.into());
        }
        if job
            .expires_at_ms
            .is_some_and(|expiry| expiry <= jiff::Timestamp::now().as_millisecond().max(0) as u64)
        {
            return Err("RESULT_EXPIRED".into());
        }
        let root_id = job.artifact.clone().ok_or("RESULT_NOT_READY")?;
        let failed_batch_diagnostic = job.state == jobs::State::Failed
            && matches!(
                job.error.as_deref(),
                Some("RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED" | "RESEARCH_BATCH_SOURCE_RETRYABLE")
            )
            && matches!(
                view,
                ResearchResultView::Summary | ResearchResultView::Export
            );
        if job.state != jobs::State::Completed && !failed_batch_diagnostic {
            return Err("RESULT_NOT_READY".into());
        }

        let (leaf_id, body) = read_result_root(&self.artifacts, &root_id)?;
        let kind = body.kind();
        if failed_batch_diagnostic && kind != ResultKind::Batch {
            return Err("RESULT_NOT_READY".into());
        }
        let export_mib = kind.export_mib();
        // The existing public instrument:INDEX:0 selector permits a batch
        // Export of exactly one leaf. Verify that leaf under the same RAM
        // reservation now, rather than reading it a second time in projection.
        let selected_instrument = match cursor.filter(|s| s.starts_with("instrument:")) {
            Some(token) => {
                if kind != ResultKind::Batch {
                    return Err("INVALID_CURSOR".into());
                }
                let parts = token.split(':').collect::<Vec<_>>();
                if parts.len() != 3 || parts[2] != "0" {
                    return Err("INVALID_CURSOR".into());
                }
                let index = parts[1].parse::<u64>().map_err(|_| "INVALID_CURSOR")?;
                let ResultBody::Batch(batch) = &body else {
                    return Err("INVALID_CURSOR".into());
                };
                let (id, child) = read_batch_leaf(&self.artifacts, batch, index)?;
                Some((index, id, child))
            }
            None => None,
        };
        Ok(PreparedResult {
            job,
            root_id,
            leaf_id,
            body,
            selected_instrument,
            export_mib,
        })
    }

    /// A larger replay can wait for an additional RAM reservation. Its owned
    /// evidence snapshot must not outlive a concurrent retention transition
    /// during that wait: recheck the exact catalog identity before rendering.
    /// Immutable SHA payloads are not reread or rewritten.
    pub(super) fn validate_prepared_job(&self, prepared: &PreparedResult) -> Result<(), String> {
        let current = self.jobs.get(&prepared.job.id)?;
        if let Some(reason) = jobs::ResultRetirement::public_reason(current.error.as_deref()) {
            return Err(reason.into());
        }
        if current
            .expires_at_ms
            .is_some_and(|expiry| expiry <= jiff::Timestamp::now().as_millisecond().max(0) as u64)
        {
            return Err("RESULT_EXPIRED".into());
        }
        if current.artifact.as_deref() != Some(prepared.root_id.as_str())
            || current.state != prepared.job.state
            || current.error != prepared.job.error
            || current.expires_at_ms != prepared.job.expires_at_ms
            || current.pinned != prepared.job.pinned
            || current.named_lineage != prepared.job.named_lineage
        {
            return Err("RESULT_NOT_READY".into());
        }
        Ok(())
    }

    pub(super) fn result_page(
        &self,
        job_id: String,
        cursor: Option<String>,
        limit: u16,
        view: ResearchResultView,
    ) -> Result<Value, String> {
        self.result_page_inner(job_id, cursor, limit, view, None)
    }

    pub(super) fn result_page_prepared(
        &self,
        job_id: String,
        cursor: Option<String>,
        limit: u16,
        view: ResearchResultView,
        prepared: PreparedResult,
    ) -> Result<Value, String> {
        self.result_page_inner(job_id, cursor, limit, view, Some(prepared))
    }

    fn result_page_inner(
        &self,
        job_id: String,
        cursor: Option<String>,
        limit: u16,
        view: ResearchResultView,
        prepared: Option<PreparedResult>,
    ) -> Result<Value, String> {
        let (j, cached) = match prepared {
            Some(prepared) => {
                if prepared.job.id != job_id {
                    return Err("RESULT_NOT_READY".into());
                }
                (
                    prepared.job,
                    Some((
                        prepared.root_id,
                        prepared.leaf_id,
                        prepared.body,
                        prepared.selected_instrument,
                    )),
                )
            }
            None => (self.jobs.get(&job_id)?, None),
        };
        if let Some(reason) = jobs::ResultRetirement::public_reason(j.error.as_deref()) {
            return Err(reason.into());
        }
        let artifact = j.artifact.clone().ok_or("RESULT_NOT_READY")?;
        // A batch where every instrument failed retains its immutable
        // diagnostic root. Only its top-level summary/export can be read:
        // failed jobs do not acquire a tradable or re-playable result.
        let failed_batch_diagnostic = j.state == jobs::State::Failed
            && matches!(
                j.error.as_deref(),
                Some("RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED" | "RESEARCH_BATCH_SOURCE_RETRYABLE")
            )
            && matches!(
                view,
                ResearchResultView::Summary | ResearchResultView::Export
            )
            && cursor.is_none();
        if j.state != jobs::State::Completed && !failed_batch_diagnostic {
            return Err("RESULT_NOT_READY".into());
        }
        let signing_key = self.jobs.cursor_signing_key()?;
        let signed = cursor
            .as_deref()
            .filter(|s| s.starts_with("r1."))
            .map(|s| cursor::Cursor::decode(s, &signing_key))
            .transpose()?;
        // Explicit instrument:INDEX:0 is only a first-page selector for a
        // batch. Continuation always requires an authenticated page token.
        let selector = match cursor.as_deref() {
            Some(value) if value.starts_with("r1.") => None,
            // Immutable case index, scoped by the already-authorized Research
            // job and verified against the signed child artifact graph below.
            Some(value) if value.starts_with("case:") => None,
            Some(value) if value.starts_with("instrument:") => {
                let parts = value.split(':').collect::<Vec<_>>();
                if parts.len() != 3 || parts[2] != "0" {
                    return Err("INVALID_CURSOR".into());
                }
                Some(parts[1].parse::<u64>().map_err(|_| "INVALID_CURSOR")?)
            }
            Some(_) => return Err("INVALID_CURSOR".into()),
            None => None,
        };
        let (leaf_artifact, body, selected_cache) = match cached {
            Some((root_id, leaf_id, body, selected)) => {
                if root_id != artifact {
                    return Err("RESULT_NOT_READY".into());
                }
                (leaf_id, body, selected)
            }
            None => {
                let (leaf_id, body) = read_result_root(&self.artifacts, &artifact)?;
                (leaf_id, body, None)
            }
        };
        let kind = body.kind();
        if failed_batch_diagnostic && kind != ResultKind::Batch {
            return Err("RESULT_NOT_READY".into());
        }
        if selector.is_some() && kind != ResultKind::Batch {
            return Err("INVALID_CURSOR".into());
        }
        match &body {
            ResultBody::Replay(replay) => {
                require_replay_lineage(&self.artifacts, &j, replay)?;
                if cursor
                    .as_deref()
                    .is_some_and(|token| token.starts_with("case:"))
                    || signed
                        .as_ref()
                        .is_some_and(|token| token.instrument.is_some())
                {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                }
                return project_replay(
                    &self.artifacts,
                    replay,
                    ReplayProjection {
                        job_id: &job_id,
                        root: &artifact,
                        leaf: &leaf_artifact,
                        expires_at_ms: j.expires_at_ms,
                        cursor: cursor.as_deref(),
                        signed: signed.as_ref(),
                        limit,
                        view,
                        instrument: None,
                        signing_key: &signing_key,
                    },
                );
            }
            ResultBody::Batch(batch) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if failed_batch_diagnostic && batch.summary.completed != 0 {
                    return Err("RESULT_NOT_READY".into());
                }
                if cursor
                    .as_deref()
                    .is_some_and(|token| token.starts_with("case:"))
                    || (view == ResearchResultView::Export && signed.is_some())
                {
                    return Err("INVALID_CURSOR".into());
                }
                let index = signed
                    .as_ref()
                    .and_then(|token| token.instrument)
                    .or(selector);
                if let Some(index) = index {
                    let (id, child) = match selected_cache {
                        Some((cached_index, id, child)) => {
                            if cached_index != index {
                                return Err("INVALID_CURSOR".into());
                            }
                            (id, child)
                        }
                        None => read_batch_leaf(&self.artifacts, batch, index)?,
                    };
                    if let Some(token) = &signed {
                        token.matches(&job_id, &artifact, &id, view)?;
                    }
                    return project_replay(
                        &self.artifacts,
                        &child,
                        ReplayProjection {
                            job_id: &job_id,
                            root: &artifact,
                            leaf: &id,
                            expires_at_ms: j.expires_at_ms,
                            cursor: cursor.as_deref(),
                            signed: signed.as_ref(),
                            limit,
                            view,
                            instrument: Some(index),
                            signing_key: &signing_key,
                        },
                    );
                }
                if signed.is_some() {
                    return Err("INVALID_CURSOR".into());
                }
                return project_batch(
                    &self.artifacts,
                    batch,
                    BatchProjection {
                        job_id: &job_id,
                        root_id: &artifact,
                        leaf_id: &leaf_artifact,
                        expires_at_ms: j.expires_at_ms,
                        cursor: cursor.as_deref(),
                        view,
                    },
                );
            }
            ResultBody::GraphGrid(grid) => {
                require_grid_lineage(&self.artifacts, &j, grid)?;
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return graph_grid_page(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    j.expires_at_ms,
                    grid,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::GraphGridProof(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() {
                    return Err("INVALID_CURSOR".into());
                }
                return graph_grid_proof::project(&self.artifacts, &job_id, &artifact, root, view);
            }
            ResultBody::GraphGridCostStress(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return graph_grid_cost_stress::project(
                    self,
                    &job_id,
                    &artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::GraphGridOosCostStress(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return graph_grid_oos_cost_stress::project(
                    self,
                    &job_id,
                    &artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::GraphGridOosTemporalAttribution(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return graph_grid_oos_temporal_attribution::project(
                    self,
                    &job_id,
                    &artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::GraphGridOosMultiPeriodRobustness(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return graph_grid_oos_multi_period_robustness::project(
                    self,
                    &job_id,
                    &artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::GraphGridAnchorTransfer(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return graph_grid_anchor_transfer::project(
                    self,
                    &job_id,
                    &artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::EventStudy(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return event_study::project(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::MultivariateStudy(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return multivariate::project(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::HypothesisFamily(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return hypothesis::project_family(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::HypothesisStudy(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return hypothesis::project(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::NumericHypothesis(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return hypothesis::numeric::project(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::BasketBacktest(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return basket_backtest::project(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::DatedBacktest(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return super::dated_backtest::project(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::MixedBacktest(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return linear_backtest::project_mixed(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::LinearBacktest(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return linear_backtest::project(
                    &self.artifacts,
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::JointSeries(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                return joint_result::project(
                    &self.artifacts,
                    &job_id,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    cursor.as_deref(),
                    view,
                );
            }
            ResultBody::JointGraph(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                return joint_graph_result::project(
                    &self.artifacts,
                    &job_id,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    cursor.as_deref(),
                    view,
                );
            }
            ResultBody::Portfolio(root) => {
                if let Some(lineage) = &j.named_lineage {
                    let missing = || "NAMED_HISTORICAL_LINEAGE_MISSING".to_owned();
                    if root.kind != PortfolioKind::PortfolioBacktest
                        || lineage.kind != jobs::NamedHistoricalKind::PortfolioBacktest
                    {
                        return Err(missing());
                    }
                    let evidence = root.named_portfolio_evidence.as_ref().ok_or_else(missing)?;
                    lineage.verify(&evidence.request)?;
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return match root.kind {
                    PortfolioKind::PortfolioBacktest => portfolio_backtest::project(
                        self,
                        &job_id,
                        &artifact,
                        j.expires_at_ms,
                        root,
                        signed.as_ref(),
                        limit,
                        view,
                        &signing_key,
                    ),
                    PortfolioKind::JointGatePortfolioBacktest => portfolio_joint_gate::project(
                        self,
                        &job_id,
                        &artifact,
                        j.expires_at_ms,
                        root,
                        signed.as_ref(),
                        limit,
                        view,
                        &signing_key,
                    ),
                };
            }
            ResultBody::PortfolioValidation(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return portfolio_validation_result::project(
                    self,
                    &job_id,
                    &artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::PortfolioTransfer(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return portfolio_anchor_transfer_result::project(
                    self,
                    &job_id,
                    &artifact,
                    j.expires_at_ms,
                    root,
                    signed.as_ref(),
                    limit,
                    view,
                    &signing_key,
                );
            }
            ResultBody::PairResidual(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                return pair_residual_result::project(
                    &self.artifacts,
                    &job_id,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    cursor.as_deref(),
                    view,
                );
            }
            ResultBody::PairLagged(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                // This specialized projection returns before the common cursor
                // check below. Authenticate the same job/root/leaf/view binding
                // here, and never treat an unsigned selector as a page offset.
                if cursor.is_some() && signed.is_none() {
                    return Err("INVALID_CURSOR".into());
                }
                if let Some(token) = &signed {
                    token.matches(&job_id, &artifact, &leaf_artifact, view)?;
                    if token.instrument.is_some() {
                        return Err("INVALID_CURSOR".into());
                    }
                }
                return pair_lagged_result::project(
                    &self.artifacts,
                    &job_id,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    pair_lagged_result::Page {
                        root_id: &artifact,
                        cursor: signed.as_ref(),
                        limit,
                        signing_key: &signing_key,
                    },
                    view,
                );
            }
            ResultBody::PairWalkForward(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                return pair_walk_forward_result::project(
                    &self.artifacts,
                    &job_id,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    cursor.as_deref(),
                    view,
                );
            }
            ResultBody::PairSensitivity(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                return pair_sensitivity_result::project(
                    &self.artifacts,
                    &job_id,
                    &leaf_artifact,
                    j.expires_at_ms,
                    root,
                    cursor.as_deref(),
                    view,
                );
            }
            ResultBody::DatedSource(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                return super::dated_sources::result_page(
                    &self.artifacts,
                    root,
                    cursor.as_deref(),
                    view,
                );
            }
            ResultBody::Benchmark(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                if cursor.is_some() {
                    return Err("INVALID_CURSOR".into());
                }
                if artifact != leaf_artifact || root.producer != j.producer {
                    return Err("BENCHMARK_RESULT_INVALID".into());
                }
                return benchmark::project(root, &job_id, &artifact, j.expires_at_ms, view);
            }
            ResultBody::PinnedDataset(root) => {
                if j.named_lineage.is_some() {
                    return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
                }
                return pin_dataset::result_page(&self.artifacts, root, cursor.as_deref(), view);
            }
            ResultBody::MarketPages(_) => {}
            ResultBody::Link { .. } => return Err("RESULT_MANIFEST_INVALID".into()),
        }
        let ResultBody::MarketPages(root) = body else {
            return Err("RESULT_MANIFEST_INVALID".into());
        };
        if j.named_lineage.is_some() {
            return Err("NAMED_HISTORICAL_LINEAGE_MISSING".into());
        }
        if cursor
            .as_deref()
            .is_some_and(|token| token.starts_with("case:"))
        {
            return Err("INVALID_CURSOR".into());
        }
        if matches!(
            view,
            ResearchResultView::Equity | ResearchResultView::Variants
        ) {
            return Err("MARKET_RESULT_VIEW_UNAVAILABLE".into());
        }
        if let Some(token) = &signed {
            token.matches(&job_id, &artifact, &leaf_artifact, view)?;
            if token.instrument.is_some() || view == ResearchResultView::Export {
                return Err("INVALID_CURSOR".into());
            }
        }
        let offset = signed.as_ref().map_or(0, |s| s.offset);
        if matches!(view, ResearchResultView::Export) {
            if signed.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            return serialize_result_page(SourceExportPage {
                view: "export",
                schema: "okx.research.export/448.1",
                job_id: &job_id,
                result_id: &artifact,
                leaf_id: &leaf_artifact,
                expires_at_ms: j.expires_at_ms,
                integrity: finish_export_integrity(
                    None,
                    result_reexecution::ReexecutionProof::missing_inputs(),
                    false,
                    None,
                    Some(replay_page_proof_checked::<MarketRow>(
                        &self.artifacts,
                        &root.row_pages,
                        root.total_rows,
                        50,
                        false,
                        |row| root.validate_row(row),
                    )?),
                    None,
                )?,
                dataset_hash: (),
                result_hash: (),
                economic_audit: (),
                code_version: (),
                producer: root.producer.as_ref(),
                experiment_artifact: (),
                batch_summary: None,
                read_data_via: &["trades"],
                side_effects: "none",
            });
        }
        let summary = MarketSummary {
            kind: "market",
            result_artifact: &leaf_artifact,
            total_rows: root.total_rows,
            sources: root.sources(),
            read_data_via: &["trades"],
        };
        let metadata = MarketResultMetadata {
            job_id: &job_id,
            artifact: &artifact,
            expires_at_ms: j.expires_at_ms,
            summary,
            economic_audit: (),
            grid: (),
            dataset_hash: (),
            code_version: (),
            producer: root.producer.as_ref(),
            result_hash: (),
            experiment_artifact: (),
        };
        if matches!(view, ResearchResultView::Summary) {
            if cursor.is_some() {
                return Err("INVALID_CURSOR".into());
            }
            return serialize_result_page(ResultPage {
                view: "summary",
                metadata,
                rows: Vec::<()>::new(),
                total_rows: 0,
                returned_rows: 0,
                next_cursor: None,
            });
        }
        let total = root.total_rows;
        let mut page: Vec<MarketRow> = read_page_window(
            &self.artifacts,
            &root.row_pages,
            total,
            50,
            offset,
            limit,
            cursor.is_some(),
        )?;
        for row in &page {
            root.validate_row(row)?;
        }
        trim_result_rows(&mut page)?;
        let next = if offset + page.len() < total {
            Some(
                cursor::Cursor::new(
                    &job_id,
                    &artifact,
                    &leaf_artifact,
                    view,
                    offset + page.len(),
                    None,
                )
                .encode(&signing_key)?,
            )
        } else {
            None
        };
        serialize_result_page(MarketTradesPage {
            view: "trades",
            metadata,
            assumptions: (),
            job_id: &job_id,
            artifact: &artifact,
            summary,
            returned_rows: page.len(),
            rows: page,
            total_rows: total,
            next_cursor: next,
        })
    }
}

#[cfg(test)]
mod presentation_wire_tests {
    use super::*;
    use crate::analytics::contracts::{BatchEconomicTotals, BatchQuality};

    #[test]
    fn summary_dto_preserves_nulls_conditional_graph_fields_and_batch_rows() {
        let manifest = json!({
            "summary":{"pnl_exact":"12"},
            "grid":{"selected":{"fast":9}},
            "graph_signal":{"signal_step":"enter"},
            "graph_oos":null
        });
        let row = BatchInstrument::Failed(super::super::contracts::BatchFailed {
            index: 1,
            instrument: "BTC-USDT-SWAP".into(),
            reason_code: "SOURCE_UNAVAILABLE".into(),
        });
        let wire = serialize_result_page(ResultPage {
            view: "summary",
            metadata: ResultMetadata::new("j", "sha256:root", None, &manifest),
            rows: vec![BatchSummaryRow::from_row(&row)],
            total_rows: 1,
            returned_rows: 1,
            next_cursor: None,
        })
        .unwrap();
        assert_eq!(
            wire,
            json!({
                "view":"summary",
                "metadata":{
                    "job_id":"j","artifact":"sha256:root","expires_at_ms":null,
                    "summary":{"pnl_exact":"12"},"economic_audit":null,
                    "grid":{
                        "selected":{"fast":9},"train":null,
                        "test":{"pnl_exact":"12"},"split_index":null,
                        "train_dataset_hash":null,"train_range":null,"test_range":null,
                        "warmup_bars":null,"seed":null,"strategy_id":null,
                        "selection_warning":null
                    },
                    "dataset_hash":null,"code_version":null,"producer":null,
                    "result_hash":null,"experiment_artifact":null,
                    "graph_signal":{"signal_step":"enter"}
                },
                "rows":[{
                    "index":1,"instrument":"BTC-USDT-SWAP",
                    "product":null,"quote_currency":null,"net_pnl_exact":null,
                    "economic_audit":null,"state":"failed","reason_code":"SOURCE_UNAVAILABLE",
                    "artifact":null,"dataset_hash":null,"trades_cursor":null
                }],
                "total_rows":1,"returned_rows":1,"next_cursor":null
            })
        );
        assert!(wire["metadata"].get("graph_oos").is_none());
    }

    #[test]
    fn source_export_dto_preserves_nulls_and_typed_batch_summary() {
        let render = |batch_summary: Option<&BatchSummary>| {
            serialize_result_page(SourceExportPage {
                view: "export",
                schema: "okx.research.export/448.1",
                job_id: "job",
                result_id: "sha256:result",
                leaf_id: "sha256:leaf",
                expires_at_ms: Some(123),
                integrity: ExportIntegrity {
                    quality: ExportIntegrityQuality::Partial,
                    evidence_scope: ExportEvidenceScope::PartialSources,
                    counts_verified: true,
                    checksums_verified: true,
                    dataset_verified: false,
                    funding_capture_verified: false,
                    sources_verified: false,
                    summary_trades_reconciled: false,
                    semantic_reexecution_verified: false,
                    trades: None,
                    rows: None,
                    equity: None,
                    experiment: None,
                    reexecution: result_reexecution::ReexecutionProof::missing_inputs(),
                },
                dataset_hash: (),
                result_hash: (),
                economic_audit: (),
                code_version: (),
                producer: None,
                experiment_artifact: (),
                batch_summary,
                read_data_via: &["summary"],
                side_effects: "none",
            })
            .unwrap()
        };
        let wire = render(None);
        assert_eq!(
            wire,
            json!({
                "view":"export","schema":"okx.research.export/448.1",
                "job_id":"job","result_id":"sha256:result","leaf_id":"sha256:leaf",
                "expires_at_ms":123,
                "integrity":{
                    "quality":"partial","evidence_scope":"result_pages_or_partial_sources",
                    "counts_verified":true,"checksums_verified":true,"dataset_verified":false,
                    "funding_capture_verified":false,"sources_verified":false,
                    "summary_trades_reconciled":false,"semantic_reexecution_verified":false,
                    "trades":null,"rows":null,"equity":null,"experiment":null,
                    "reexecution":{"schema":"okx.research.immutable-reexecution/v1",
                        "quality":"not_verified","reason_code":"LEGACY_EXPERIMENT_INPUTS_NOT_RETAINED"}
                },
                "dataset_hash":null,"result_hash":null,
                "economic_audit":null,"code_version":null,"producer":null,
                "experiment_artifact":null,"batch_summary":null,
                "read_data_via":["summary"],"side_effects":"none"
            })
        );
        let summary = BatchSummary {
            semantics: "independent_replays".into(),
            quality: BatchQuality::Partial,
            completed: 0,
            failed: 2,
            economic_totals: BatchEconomicTotals::from_rows(&[]).unwrap(),
        };
        let batch = render(Some(&summary));
        assert_eq!(batch["batch_summary"]["failed"], 2);
        assert_eq!(batch["batch_summary"]["quality"], "partial");
        assert!(batch.get("graph_oos").is_none());
    }

    #[test]
    fn variants_and_equity_pages_match_complete_legacy_wire() {
        let manifest = json!({
            "summary":{"trades":0},"producer":{"binary_sha256":"sha256:binary"},
            "graph_oos":null
        });
        let expected_metadata = json!({
            "job_id":"job","artifact":"sha256:root","expires_at_ms":null,
            "summary":{"trades":0},"economic_audit":null,"grid":null,
            "dataset_hash":null,"code_version":null,
            "producer":{"binary_sha256":"sha256:binary"},
            "result_hash":null,"experiment_artifact":null
        });
        let variant_rows = vec![json!({"candidate":"v1","score":12})];
        let variant = serialize_result_page(ResultPage {
            view: "variants",
            metadata: ResultMetadata::new("job", "sha256:root", None, &manifest),
            rows: variant_rows,
            total_rows: 3,
            returned_rows: 1,
            next_cursor: Some("signed-variant".into()),
        })
        .unwrap();
        assert_eq!(
            variant,
            json!({
                "view":"variants","metadata":expected_metadata.clone(),
                "rows":[{"candidate":"v1","score":12}],
                "total_rows":3,"returned_rows":1,"next_cursor":"signed-variant"
            })
        );

        let equity = serialize_result_page(ResultPage {
            view: "equity",
            metadata: ResultMetadata::new("job", "sha256:root", None, &manifest),
            rows: vec![json!([1_000, "150.00"])],
            total_rows: 1,
            returned_rows: 1,
            next_cursor: None,
        })
        .unwrap();
        assert_eq!(
            equity,
            json!({
                "view":"equity","metadata":expected_metadata,
                "rows":[[1_000,"150.00"]],
                "total_rows":1,"returned_rows":1,"next_cursor":null
            })
        );
        assert!(variant["metadata"].get("graph_oos").is_none());
        assert!(equity["metadata"].get("graph_signal").is_none());
    }

    #[test]
    fn trades_page_preserves_legacy_top_level_summary_assumptions_and_cursor() {
        let manifest = json!({
            "test":{"summary":{"pnl_exact":"7","assumptions":{"funding":"zero"}}}
        });
        let wire = serialize_result_page(TradesPage {
            view: "trades",
            metadata: ResultMetadata::new("job", "sha256:root", Some(10), &manifest),
            assumptions: manifest
                .pointer("/summary/assumptions")
                .or_else(|| manifest.pointer("/test/summary/assumptions")),
            job_id: "job",
            artifact: "sha256:root",
            summary: manifest
                .get("summary")
                .or_else(|| manifest.pointer("/test/summary")),
            rows: vec![json!({"instrument":"BTC-USDT-SWAP"})],
            total_rows: 2,
            returned_rows: 1,
            next_cursor: Some("signed-cursor".into()),
        })
        .unwrap();
        assert_eq!(
            wire,
            json!({
                "view":"trades",
                "metadata":{
                    "job_id":"job","artifact":"sha256:root","expires_at_ms":10,
                    "summary":{"pnl_exact":"7","assumptions":{"funding":"zero"}},
                    "economic_audit":null,"grid":null,"dataset_hash":null,
                    "code_version":null,"producer":null,"result_hash":null,
                    "experiment_artifact":null
                },
                "assumptions":{"funding":"zero"},"job_id":"job",
                "artifact":"sha256:root",
                "summary":{"pnl_exact":"7","assumptions":{"funding":"zero"}},
                "rows":[{"instrument":"BTC-USDT-SWAP"}],
                "returned_rows":1,"total_rows":2,"next_cursor":"signed-cursor"
            })
        );
        assert_eq!(wire["metadata"]["summary"]["pnl_exact"], "7");
        assert_eq!(wire["assumptions"], json!({"funding":"zero"}));
        assert_eq!(wire["summary"]["pnl_exact"], "7");
        assert_eq!(wire["rows"], json!([{"instrument":"BTC-USDT-SWAP"}]));
        assert_eq!(wire["returned_rows"], 1);
        assert_eq!(wire["total_rows"], 2);
        assert_eq!(wire["next_cursor"], "signed-cursor");
        assert_eq!(wire["metadata"]["grid"], Value::Null);
        assert!(wire["metadata"].get("graph_signal").is_none());
    }
}

#[cfg(test)]
mod result_kind_tests {
    use super::*;

    #[test]
    fn batch_rejects_forged_totals_and_different_sha_page() {
        let (root, service) = super::super::artifact_job_fixtures::service();
        let store = &service.artifacts;
        let row = super::super::artifact_job_fixtures::audited_batch_row(
            0, "USDT", "1", "0", "0", "0", "1",
        );
        let (_, id) = BatchManifest::publish(store, None, vec![row]).unwrap();
        let address = ArtifactId::try_from(id).unwrap();
        let mut batch: BatchManifest = read_bounded_evidence(store, &address).unwrap();
        batch.summary.completed = 0;
        assert_eq!(batch.validate().unwrap_err(), "BATCH_MANIFEST_MISMATCH");
        batch.summary.completed = 1;
        let different = super::super::artifact_job_fixtures::audited_batch_row(
            0, "USDT", "2", "0", "0", "0", "2",
        );
        batch.row_pages[0] =
            ArtifactId::try_from(store.publish_evidence(&vec![different]).unwrap().0).unwrap();
        batch.validate().unwrap();
        assert_eq!(
            project_batch(
                store,
                &batch,
                BatchProjection {
                    job_id: "job",
                    root_id: "root",
                    leaf_id: "leaf",
                    expires_at_ms: None,
                    cursor: None,
                    view: ResearchResultView::Export,
                }
            )
            .unwrap_err(),
            "BATCH_PAGE_CONTENT_MISMATCH"
        );
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_unknown_tags_and_mixed_manifest_routes() {
        for tag in [json!("future_result"), json!(null), json!(false), json!({})] {
            let manifest = json!({"kind":tag,"trade_pages":[],"total_trades":0});
            assert_eq!(
                ResultKind::from_manifest(&manifest).unwrap_err(),
                "RESULT_KIND_UNSUPPORTED"
            );
        }
        for manifest in [
            json!({"kind":"portfolio_backtest","result_artifact":"sha256:leaf"}),
            json!({"result_artifact":"sha256:leaf","trade_pages":[]}),
            json!({"trade_pages":[],"row_pages":[]}),
            json!({"kind":"research_batch","schema":"future","instruments":[]}),
            json!({"unrelated":true}),
        ] {
            assert_eq!(
                ResultKind::from_manifest(&manifest).unwrap_err(),
                "RESULT_MANIFEST_INVALID"
            );
        }
        assert_eq!(
            ResultKind::from_manifest(&json!({"trade_pages":[],"total_trades":0})),
            Ok(ResultKind::Replay)
        );
        assert_eq!(
            ResultKind::from_manifest(&json!({"kind":"portfolio_validation"}))
                .unwrap()
                .export_mib(),
            2304
        );
        assert_eq!(
            ResultKind::from_manifest(&json!({"kind":"portfolio_anchor_transfer"}))
                .unwrap()
                .export_mib(),
            3072
        );
    }

    #[test]
    fn rejects_unknown_and_nested_wrapper_leaves_at_sha_boundary() {
        let (root, service) = super::super::artifact_job_fixtures::service();
        let store = &service.artifacts;
        let foreign = store
            .publish_evidence(&json!({"kind":"future","trade_pages":[]}))
            .unwrap()
            .0;
        let wrapper = store
            .publish_evidence(&json!({"result_artifact":foreign}))
            .unwrap()
            .0;
        assert_eq!(
            read_result_root(store, &wrapper).err().unwrap(),
            "RESULT_KIND_UNSUPPORTED"
        );
        let market = store
            .publish_evidence(&json!({
                "kind":"market","schema":super::super::market::MARKET_RESULT_SCHEMA,"result_artifact":foreign
            }))
            .unwrap()
            .0;
        assert_eq!(
            read_result_root(store, &market).err().unwrap(),
            "RESULT_KIND_UNSUPPORTED"
        );
        let replay = store
            .publish_evidence(&json!({"trade_pages":[],"total_trades":0}))
            .unwrap()
            .0;
        let market = store
            .publish_evidence(&json!({
                "kind":"market","schema":super::super::market::MARKET_RESULT_SCHEMA,"result_artifact":replay
            }))
            .unwrap()
            .0;
        assert_eq!(
            read_result_root(store, &market).err().unwrap(),
            "RESULT_MANIFEST_INVALID"
        );
        let nested = store
            .publish_evidence(&json!({"result_artifact":wrapper}))
            .unwrap()
            .0;
        assert_eq!(
            read_result_root(store, &nested).err().unwrap(),
            "RESULT_MANIFEST_INVALID"
        );
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod replay_link_tests {
    use super::*;

    #[test]
    fn structural_graph_links_and_replay_counts_are_checked_without_reexecution() {
        let inputs = json!({
            "graph_spec":{"graph":{"version":"graph-test/v1"}},
            "graph_oos_policy":{"version":"oos-test/v1","split_index":7}
        });
        let manifest = json!({
            "trade_pages":[],"total_trades":3,"summary":{"trades":3},
            "graph_signal":{"version":"graph-test/v1"},
            "graph_oos":{"policy":{"version":"oos-test/v1","split_index":7}}
        });
        assert_eq!(
            verify_replay_manifest_links(Some(&inputs), &manifest, true),
            Ok(true)
        );
        let mut forged_graph = manifest.clone();
        forged_graph["graph_signal"]["version"] = json!("other");
        assert_eq!(
            verify_replay_manifest_links(Some(&inputs), &forged_graph, true).unwrap_err(),
            "EXPORT_REPLAY_REFERENCE_MISMATCH"
        );
        let mut forged_policy = manifest.clone();
        forged_policy["graph_oos"]["policy"]["split_index"] = json!(8);
        assert_eq!(
            verify_replay_manifest_links(Some(&inputs), &forged_policy, true).unwrap_err(),
            "EXPORT_REPLAY_REFERENCE_MISMATCH"
        );
        let mut forged_count = manifest.clone();
        forged_count["summary"]["trades"] = json!(4);
        assert_eq!(
            verify_replay_manifest_links(Some(&inputs), &forged_count, true).unwrap_err(),
            "EXPORT_REPLAY_COUNT_MISMATCH"
        );
        let mut legacy = manifest.clone();
        legacy.as_object_mut().unwrap().remove("summary");
        assert_eq!(
            verify_replay_manifest_links(Some(&inputs), &legacy, true),
            Ok(false)
        );
    }
}
