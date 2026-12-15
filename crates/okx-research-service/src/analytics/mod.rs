mod benchmark;
mod budget;
pub const RESEARCH_MEMORY_ADMISSION_MIB: u32 = budget::MEMORY_TOTAL_MIB;
mod basket_backtest;
pub mod cache;
pub mod candidate_progress;
pub mod cpu_executor;
mod cursor;
mod dated_backtest;
pub mod dated_sources;
mod decision;
mod economic_basis;
mod economic_scenario;
mod event_study;
mod experiment_sources;
mod graph_compare;
mod graph_grid;
mod graph_grid_anchor_transfer;
mod graph_grid_cost_stress;
mod graph_grid_deep_proof;
mod graph_grid_lineage;
mod graph_grid_oos_cost_stress;
mod graph_grid_oos_diagnostics;
mod graph_grid_oos_multi_period_robustness;
mod graph_grid_oos_temporal_attribution;
mod graph_grid_proof;
mod graph_grid_selection;
mod graph_signal;
mod graph_sources;
mod hypothesis;
mod multivariate;
pub use graph_signal::CapturedGraphRequest;
mod contracts;
pub mod jobs;
mod joint_contracts;
mod joint_graph;
mod joint_graph_result;
mod joint_result;
mod joint_series;
mod linear_backtest;
mod market;
pub mod named_graph;
pub mod named_portfolio;
mod pair_contracts;
mod pair_lagged;
mod pair_lagged_result;
mod pair_residual;
mod pair_residual_result;
mod pair_sensitivity;
mod pair_sensitivity_result;
mod pair_sources;
mod pair_walk_forward;
mod pair_walk_forward_result;
mod pin_dataset;
mod pinned_dataset;
pub mod planner;
mod portfolio_anchor_transfer;
mod portfolio_anchor_transfer_result;
mod portfolio_backtest;
mod portfolio_contracts;
mod portfolio_joint_gate;
mod portfolio_validation;
mod portfolio_validation_result;
mod research;
mod resource_gate;
mod resource_observation;
mod result;
mod result_integrity;
mod result_reexecution;
mod retention_dto;
pub mod sources;
mod strategy_signal;

use contracts::*;
use economic_basis::*;
use futures_util::{StreamExt, stream};
use okx_research::{
    ArtifactId, ResearchArtifactStore,
    strategy_registry::{self as replay, Costs, Mechanics, ReplaySpec},
};
use okx_research_protocol::analytics::*;
use okx_research_protocol::research_ipc::{SignalDecision, SignalPosition, SignalRequest};
use okx_strategy_core::query_plan::CompositionAdmissionError;
use retention_dto::{RetentionCollectionCounts, RetentionCollectionReceipt, RetentionStorageStats};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};

#[cfg(test)]
use result::verify_export_manifest;

// One existing runner count, now observable without polling or sleeps.
// A runner is drained only after releasing its service and resource handles.
struct RunnerGuard(tokio::sync::watch::Sender<usize>);
impl RunnerGuard {
    fn new(count: tokio::sync::watch::Sender<usize>) -> Self {
        count.send_modify(|active| *active += 1);
        Self(count)
    }
}
impl Drop for RunnerGuard {
    fn drop(&mut self) {
        self.0.send_modify(|active| *active -= 1);
    }
}
fn drain_count(durable: u64, runners: &tokio::sync::watch::Sender<usize>) -> u64 {
    durable.max(*runners.borrow() as u64)
}

/// The last startup-only sweep result is immutable after service admission.
/// It is exposed through existing retention storage diagnostics, not a new API.
#[derive(Clone)]
enum StartupOrphanSweep {
    Completed { removed_files: usize },
    Deferred { reason_code: &'static str },
}

/// Immutable evidence is parsed by one walker. Expired roots contribute only
/// known typed dependencies to the garbage set; protected and startup roots
/// additionally protect existing SHA evidence referenced by legacy or future
/// fields. Missing generic hash strings are often domain-result hashes, not
/// artifact links; missing mandatory typed dependencies always fail closed.
#[derive(Default)]
struct ShaReachabilityScan {
    json_values: usize,
    verified_bytes: u64,
}

enum ShaWalk<'a> {
    Expired,
    Protected(&'a mut ShaReachabilityScan),
    Startup(&'a mut ShaReachabilityScan),
}

impl ShaWalk<'_> {
    fn is_startup(&self) -> bool {
        matches!(self, Self::Startup(_))
    }
    fn generic_scan(&mut self) -> Option<&mut ShaReachabilityScan> {
        match self {
            Self::Expired => None,
            Self::Protected(scan) | Self::Startup(scan) => Some(&mut **scan),
        }
    }
    fn failure(&self, startup: &'static str, retention: &'static str) -> String {
        if self.is_startup() {
            startup.into()
        } else {
            retention.into()
        }
    }
}

/// Catalog/OS errors are not public reason codes and may contain local paths.
fn startup_orphan_reason_code(reason: &str) -> &'static str {
    match reason {
        "RESEARCH_ORPHAN_ROOT_SCAN_LIMIT" => "RESEARCH_ORPHAN_ROOT_SCAN_LIMIT",
        "RESEARCH_ORPHAN_GRAPH_DEPTH_LIMIT" => "RESEARCH_ORPHAN_GRAPH_DEPTH_LIMIT",
        "RESEARCH_ORPHAN_GRAPH_NODE_LIMIT" => "RESEARCH_ORPHAN_GRAPH_NODE_LIMIT",
        "RESEARCH_ORPHAN_JSON_SCAN_LIMIT" => "RESEARCH_ORPHAN_JSON_SCAN_LIMIT",
        "RESEARCH_ORPHAN_READ_BUDGET" => "RESEARCH_ORPHAN_READ_BUDGET",
        "RESEARCH_ORPHAN_INVALID_ID" => "RESEARCH_ORPHAN_INVALID_ID",
        "RESEARCH_ORPHAN_RETAINED_EVIDENCE_INVALID" => "RESEARCH_ORPHAN_RETAINED_EVIDENCE_INVALID",
        "RESEARCH_ORPHAN_EVIDENCE_MISSING" => "RESEARCH_ORPHAN_EVIDENCE_MISSING",
        "RESEARCH_ORPHAN_EVIDENCE_UNSAFE" => "RESEARCH_ORPHAN_EVIDENCE_UNSAFE",
        "RESEARCH_ORPHAN_EVIDENCE_CORRUPT" => "RESEARCH_ORPHAN_EVIDENCE_CORRUPT",
        "RESEARCH_ORPHAN_EVIDENCE_STAT_FAILED" => "RESEARCH_ORPHAN_EVIDENCE_STAT_FAILED",
        _ => "RESEARCH_ORPHAN_SWEEP_FAILED",
    }
}

#[derive(Clone)]
pub struct AnalyticsService {
    sources: sources::Sources,
    cpu: cpu_executor::CpuExecutor,
    jobs: jobs::Jobs,
    producer: Option<crate::producer::Producer>,
    artifacts: ResearchArtifactStore,
    heavy: Arc<tokio::sync::Semaphore>,
    research_memory: Arc<tokio::sync::Semaphore>,
    runners: tokio::sync::watch::Sender<usize>,
    signal_slots: Arc<tokio::sync::Semaphore>,
    orphan_sweep: StartupOrphanSweep,
}
impl AnalyticsService {
    /// Legacy signal execution on the existing bounded Research CPU executor.
    /// No account state, risk admission or order sender is available here.
    pub async fn evaluate_signal(&self, request: SignalRequest) -> Result<SignalDecision, String> {
        if !request.valid() {
            return Err("INVALID_SIGNAL_REQUEST".into());
        }
        self.cpu
            .run(Default::default(), move |_| {
                let mut kernel = okx_analysis::operators::StrategyKernel::from_id(
                    &request.strategy_id,
                    request.parameters,
                )?;
                let mut signal = None;
                for bar in &request.closes {
                    signal = kernel.push_closed(bar.close)?;
                }
                let position = match signal {
                    Some(1) => SignalPosition::Long,
                    Some(-1) => SignalPosition::Short,
                    Some(0) => SignalPosition::Flat,
                    None => SignalPosition::Warmup,
                    _ => return Err("INVALID_SIGNAL_OUTPUT".into()),
                };
                Ok(SignalDecision {
                    schema: SignalDecision::SCHEMA.into(),
                    last_closed_ms: request
                        .closes
                        .last()
                        .expect("validated nonempty history")
                        .time_ms,
                    observed_bars: request.closes.len(),
                    position,
                })
            })
            .await
    }
    /// Local metadata projection only: never enters the catalog SQL owner.
    pub fn diagnostic_job(&self, id: &str) -> Value {
        self.jobs.diagnostic_readback(id)
    }
    /// Read-only Edge request lookup; unknown outside the retained job window.
    pub fn diagnostic_request(&self, invocation: &str) -> Value {
        self.jobs.diagnostic_by_invocation(invocation)
    }
    #[cfg(test)]
    pub fn new(
        root: PathBuf,
        bootstrapper: impl Into<crate::source_api::PublicSourceClient>,
    ) -> Result<Self, String> {
        let jobs = jobs::Jobs::open(root.join("research-catalog.sqlite"))?;
        Self::with_jobs(root, bootstrapper.into(), jobs)
    }
    pub fn new_scoped(
        root: PathBuf,
        bootstrapper: impl Into<crate::source_api::PublicSourceClient>,
        scope: &okx_research_protocol::research_ipc::ResearchScope,
    ) -> Result<Self, String> {
        let jobs = jobs::Jobs::open_scoped(root.join("research-catalog.sqlite"), scope)?;
        Self::with_jobs(root, bootstrapper.into(), jobs)
    }
    pub fn new_scoped_with_producer(
        root: PathBuf,
        bootstrapper: impl Into<crate::source_api::PublicSourceClient>,
        scope: &okx_research_protocol::research_ipc::ResearchScope,
        producer: crate::producer::Producer,
    ) -> Result<Self, String> {
        let jobs = jobs::Jobs::open_scoped(root.join("research-catalog.sqlite"), scope)?
            .with_producer(Some(producer.clone()));
        let mut service = Self::with_jobs(root, bootstrapper.into(), jobs)?;
        service.producer = Some(producer);
        Ok(service)
    }
    pub fn new_existing_scoped_with_producer(
        root: PathBuf,
        bootstrapper: impl Into<crate::source_api::PublicSourceClient>,
        scope: &okx_research_protocol::research_ipc::ResearchScope,
        producer: crate::producer::Producer,
    ) -> Result<Self, String> {
        let jobs = jobs::Jobs::open_existing_scoped(root.join("research-catalog.sqlite"), scope)?
            .with_producer(Some(producer.clone()));
        let mut service = Self::with_jobs(root, bootstrapper.into(), jobs)?;
        service.producer = Some(producer);
        Ok(service)
    }
    fn with_jobs(
        root: PathBuf,
        bootstrapper: crate::source_api::PublicSourceClient,
        jobs: jobs::Jobs,
    ) -> Result<Self, String> {
        let mut service = Self {
            sources: sources::Sources {
                excluded: Default::default(),
                cache: Default::default(),
                bootstrap: bootstrapper,
            },
            cpu: Default::default(),
            jobs,
            producer: None,
            runners: tokio::sync::watch::channel(0).0,
            signal_slots: Arc::new(tokio::sync::Semaphore::new(8)),
            artifacts: ResearchArtifactStore::at(root),
            heavy: Arc::new(tokio::sync::Semaphore::new(2)),
            research_memory: Arc::new(tokio::sync::Semaphore::new(
                budget::MEMORY_TOTAL_MIB as usize,
            )),
            orphan_sweep: StartupOrphanSweep::Deferred {
                reason_code: "RESEARCH_ORPHAN_NOT_RUN",
            },
        };
        // A contract cutover retires only verified, unprotected obsolete Market
        // roots, through the same catalog/evidence collector as age expiry.
        let retired = service.retire_obsolete_market()?;
        if retired.collected_jobs != 0 {
            tracing::info!(
                retired_jobs = retired.collected_jobs,
                removed_artifacts = retired.removed_artifacts,
                "obsolete Market contracts retired"
            );
        }
        service.apply_retention(jiff::Timestamp::now().as_millisecond().max(0) as u64)?;
        // A crashed worker can leave sealed SHA files after its catalog
        // reference has been retired (or before its result was committed).
        // Reconcile only before this service is published to any request
        // handler: live collect cannot safely infer that an artifact newly
        // written outside a durable job has become unreachable forever.
        service.orphan_sweep = match service.reclaim_startup_orphans() {
            Ok(removed_files) => {
                if removed_files != 0 {
                    tracing::info!(removed_files, "research startup orphan evidence reclaimed");
                }
                StartupOrphanSweep::Completed { removed_files }
            }
            Err(reason) => {
                // A damaged graph or resource budget must never turn best-
                // effort disk reclamation into a Research availability loss.
                let reason_code = startup_orphan_reason_code(&reason);
                tracing::warn!(reason_code, "research startup orphan sweep safely deferred");
                StartupOrphanSweep::Deferred { reason_code }
            }
        };
        Ok(service)
    }
    pub async fn begin_drain(
        &self,
    ) -> Result<okx_research_protocol::research_ipc::DrainStatus, String> {
        let jobs = self.jobs.clone();
        let active_jobs = tokio::task::spawn_blocking(move || jobs.begin_drain())
            .await
            .map_err(|_| "RESEARCH_DRAIN_FAILED")??;
        Ok(okx_research_protocol::research_ipc::DrainStatus {
            active_jobs: drain_count(active_jobs, &self.runners),
        })
    }
    pub async fn research(&self, request: ResearchRequest) -> Result<Value, String> {
        self.research_typed(request).await.map_err(Into::into)
    }

    pub(crate) async fn research_typed(
        &self,
        request: ResearchRequest,
    ) -> Result<Value, CompositionAdmissionError> {
        // Graph structural failure must retain its typed path before any
        // job/source I/O. Other Research operations keep their established
        // request admission and error contract.
        if matches!(
            &request,
            ResearchRequest::NamedGraphBacktest { .. }
                | ResearchRequest::NamedGraphGrid { .. }
                | ResearchRequest::NamedPortfolioBacktest { .. }
        ) {
            request.validate_named_historical()?;
        } else if matches!(&request, ResearchRequest::GraphBacktest { .. }) {
            request.validate_graph_backtest()?;
        } else if matches!(&request, ResearchRequest::GraphGrid { .. }) {
            request.validate_graph_grid()?;
        } else if matches!(&request, ResearchRequest::GraphGridProof { .. }) {
            request.validate_graph_grid_proof()?;
        } else if matches!(&request, ResearchRequest::GraphGridCostStress { .. }) {
            request.validate_graph_grid_cost_stress()?;
        } else if matches!(&request, ResearchRequest::GraphGridOosCostStress { .. }) {
            request.validate_graph_grid_oos_cost_stress()?;
        } else if matches!(
            &request,
            ResearchRequest::GraphGridOosTemporalAttribution { .. }
        ) {
            request.validate_graph_grid_oos_temporal_attribution()?;
        } else if matches!(
            &request,
            ResearchRequest::GraphGridOosMultiPeriodRobustness { .. }
        ) {
            request.validate_graph_grid_oos_multi_period_robustness()?;
        } else if matches!(&request, ResearchRequest::GraphGridAnchorTransfer { .. }) {
            request.validate_graph_grid_anchor_transfer()?;
        } else if matches!(&request, ResearchRequest::CompareResults { .. }) {
            request.validate_compare_results()?;
        } else if matches!(&request, ResearchRequest::EventStudy { .. }) {
            request.validate_event_study()?;
        } else if matches!(&request, ResearchRequest::MultivariateStudy { .. }) {
            request.validate_multivariate_study()?;
        } else if matches!(&request, ResearchRequest::DatedBacktest { .. }) {
            request.validate_dated_backtest()?;
        } else if matches!(&request, ResearchRequest::MixedBacktest { .. }) {
            request.validate_mixed_backtest()?;
        } else if matches!(&request, ResearchRequest::LinearBacktest { .. }) {
            request.validate_linear_backtest()?;
        } else if matches!(&request, ResearchRequest::BasketBacktest { .. }) {
            request.validate_basket_backtest()?;
        } else if matches!(&request, ResearchRequest::HypothesisFamily { .. }) {
            request.validate_hypothesis_family()?;
        } else if matches!(&request, ResearchRequest::HypothesisStudy { .. }) {
            request.validate_hypothesis_study()?;
        } else if matches!(&request, ResearchRequest::JointAnalysis { .. }) {
            request.validate_joint_analysis()?;
        } else if matches!(&request, ResearchRequest::JointGraphStudy { .. }) {
            request.validate_joint_graph_study()?;
        } else if matches!(&request, ResearchRequest::PortfolioBacktest { .. }) {
            request.validate_portfolio_backtest()?;
        } else if matches!(&request, ResearchRequest::JointGatePortfolioBacktest { .. }) {
            request.validate_joint_gate_portfolio_backtest()?;
        } else if matches!(&request, ResearchRequest::PortfolioAnchorTransfer { .. }) {
            request.validate_portfolio_anchor_transfer()?;
        } else if matches!(&request, ResearchRequest::DatedSource { .. }) {
            request.validate_dated_source()?;
        } else if matches!(&request, ResearchRequest::PinDataset { .. }) {
            request.validate_pin_dataset()?;
        } else if matches!(&request, ResearchRequest::PairResidualStudy { .. }) {
            request.validate_pair_residual_study()?;
        } else if !request.valid() {
            return Err("INVALID_RESEARCH_REQUEST".into());
        }
        let result: Result<Value, String> = match request {
            ResearchRequest::NamedGraphBacktest {
                idempotency_key,
                recipe,
            } => {
                return self
                    .submit_pinned_named_graph_typed(idempotency_key, *recipe)
                    .await;
            }
            ResearchRequest::NamedGraphGrid {
                idempotency_key,
                recipe,
            } => {
                return self
                    .submit_pinned_named_grid_typed(idempotency_key, *recipe)
                    .await;
            }
            ResearchRequest::NamedPortfolioBacktest {
                idempotency_key,
                recipe,
            } => {
                return self
                    .submit_pinned_named_portfolio_typed(idempotency_key, *recipe)
                    .await;
            }
            ResearchRequest::CompareResults { results } => {
                let service = self.clone();
                self.cpu
                    .run(Default::default(), move |_| {
                        service.compare_graph_results(results)
                    })
                    .await
            }
            request @ (ResearchRequest::RecordDecision { .. }
            | ResearchRequest::Decision { .. }) => {
                let service = self.clone();
                self.cpu
                    .run(Default::default(), move |_| {
                        service.research_decision(request)
                    })
                    .await
            }
            ResearchRequest::Capabilities { section } => Ok(research_capabilities_section(section)),
            ResearchRequest::Economics { cases, data_mode } => {
                economic_scenario::evaluate(cases, data_mode)
            }
            ResearchRequest::Validate {
                data_mode,
                instruments,
                timeframe_ms,
                start_ms,
                end_ms,
                range_mode,
                ..
            } => {
                if matches!(data_mode, ResearchDataMode::HistoricalObserved) {
                    return serde_json::to_value(ValidationBlocked {
                        schema: "okx.research.validation/v1",
                        status: ValidationStatus::Blocked,
                        reason_code: "HISTORICAL_RULES_AND_FEES_UNAVAILABLE",
                        side_effects: "none",
                        job_created: false,
                        quality: ValidationQuality::Partial,
                    })
                    .map_err(|error| error.to_string().into());
                }
                // Validate the canonical window before any venue I/O.
                let validation_range = match range_mode {
                    RangeMode::Strict => okx_analysis::time_series::ClosedRange::strict(
                        start_ms,
                        end_ms,
                        timeframe_ms,
                    ),
                    RangeMode::Normalize => okx_analysis::time_series::ClosedRange::normalize(
                        start_ms,
                        end_ms,
                        timeframe_ms,
                    ),
                }
                .map_err(str::to_owned)?;
                let last_closed = jiff::Timestamp::now().as_millisecond().max(0) as u64
                    / timeframe_ms
                    * timeframe_ms;
                if validation_range.end_ms > last_closed {
                    return Err("RANGE_NOT_CLOSED".into());
                }
                if validation_range.expected_bars > 2000 {
                    return Err("VALIDATION_RANGE_LIMIT:2000_CANDLES_PER_INSTRUMENT".into());
                }
                let mut rows = Vec::new();
                let mut complete = true;
                for symbol in instruments {
                    let result = self
                        .sources
                        .candles(
                            &symbol,
                            timeframe_ms,
                            validation_range.start_ms,
                            validation_range.end_ms,
                            false,
                        )
                        .await;
                    match result {
                        Ok(bars) => {
                            let evidence =
                                validation_range.coverage(bars.iter().map(|bar| bar.time));
                            if !evidence.complete {
                                complete = false;
                            }
                            rows.push(ValidationCoverage::Observed {
                                instrument: symbol,
                                source: "confirmed_closed_candles",
                                first_candle_ms: bars.first().map(|bar| bar.time),
                                last_candle_ms: bars.last().map(|bar| bar.time),
                                observed_bars: bars.len(),
                                expected_bars: validation_range.expected_bars,
                                coverage: if evidence.complete {
                                    CoverageState::Complete
                                } else {
                                    CoverageState::Partial
                                },
                                reason_code: (!evidence.complete)
                                    .then_some("CANDLE_RANGE_INCOMPLETE_OR_GAPPED"),
                                time_evidence: evidence,
                            });
                        }
                        Err(e) => {
                            complete = false;
                            rows.push(ValidationCoverage::Unavailable {
                                instrument: symbol,
                                coverage: CoverageState::Unavailable,
                                reason_code: e,
                            });
                        }
                    }
                }
                serde_json::to_value(ValidationReadback {
                    schema: "okx.research.validation/v1",
                    status: if complete {
                        ValidationStatus::Validated
                    } else {
                        ValidationStatus::Blocked
                    },
                    quality: if complete {
                        ValidationQuality::Complete
                    } else {
                        ValidationQuality::Partial
                    },
                    data_mode: "counterfactual",
                    historical_rules_and_fees: "not_observed",
                    source_coverage: rows,
                    timeframe_ms,
                    start_ms: validation_range.start_ms,
                    end_ms: validation_range.end_ms,
                    requested_range: EvidenceRange { start_ms, end_ms },
                    range_mode,
                    range_adjusted: start_ms != validation_range.start_ms
                        || end_ms != validation_range.end_ms,
                    expected_bars: validation_range.expected_bars,
                    side_effects: "none",
                    job_created: false,
                })
                .map_err(|error| error.to_string())
            }
            ResearchRequest::Status { job_id } => {
                serde_json::to_value(self.jobs.get_async(job_id).await?).map_err(|e| e.to_string())
            }
            ResearchRequest::List { limit, cursor } => {
                let catalog = self.jobs.clone();
                tokio::task::spawn_blocking(move || catalog.list(limit, cursor.as_deref()))
                    .await
                    .map_err(|_| "RESEARCH_CATALOG_READ_FAILED".to_owned())?
            }
            ResearchRequest::Cancel {
                job_id,
                idempotency_key,
            } => serde_json::to_value(self.jobs.cancel_async(job_id, idempotency_key).await?)
                .map_err(|e| e.to_string()),
            ResearchRequest::Retention { operation } => match operation {
                ResearchRetentionOperation::Inspect { job_id } => {
                    let jobs = self.jobs.clone();
                    let receipt =
                        tokio::task::spawn_blocking(move || jobs.retention_inspect(&job_id))
                            .await
                            .map_err(|_| "RESEARCH_RETENTION_WORKER_FAILED".to_owned())??;
                    serde_json::to_value(receipt)
                        .map_err(|_| "RESEARCH_RETENTION_SERIALIZATION_FAILED".to_owned())
                }
                ResearchRetentionOperation::Pin { job_id } => {
                    let jobs = self.jobs.clone();
                    let receipt =
                        tokio::task::spawn_blocking(move || jobs.retention_pin(&job_id, true))
                            .await
                            .map_err(|_| "RESEARCH_RETENTION_WORKER_FAILED".to_owned())??;
                    serde_json::to_value(receipt)
                        .map_err(|_| "RESEARCH_RETENTION_SERIALIZATION_FAILED".to_owned())
                }
                ResearchRetentionOperation::Unpin { job_id } => {
                    let jobs = self.jobs.clone();
                    let receipt =
                        tokio::task::spawn_blocking(move || jobs.retention_pin(&job_id, false))
                            .await
                            .map_err(|_| "RESEARCH_RETENTION_WORKER_FAILED".to_owned())??;
                    serde_json::to_value(receipt)
                        .map_err(|_| "RESEARCH_RETENTION_SERIALIZATION_FAILED".to_owned())
                }
                ResearchRetentionOperation::Collect { dry_run, limit } => {
                    let cancel = Arc::new(cpu_executor::Cancel::default());
                    let _lease =
                        resource_gate::acquire(&self.heavy, &self.research_memory, 256, &cancel)
                            .await?;
                    let service = self.clone();
                    let receipt = self
                        .cpu
                        .run(cancel, move |_| {
                            service.collect_retention(
                                jiff::Timestamp::now().as_millisecond().max(0) as u64,
                                limit as usize,
                                dry_run,
                            )
                        })
                        .await?;
                    serde_json::to_value(receipt)
                        .map_err(|_| "RESEARCH_RETENTION_SERIALIZATION_FAILED".to_owned())
                }
            },
            ResearchRequest::Result {
                job_id,
                cursor,
                limit,
                view,
            } => {
                if limit == 0 || limit > 50 {
                    return Err("RESULT_PAGE_LIMIT:1..50".into());
                }
                if view == ResearchResultView::Export {
                    // All exports now enter the existing Research heavy/RAM
                    // owner before decoding any unbounded artifact. One
                    // verified job/root/leaf chooses the exact additional
                    // replay reservation; no repeated SQL/SHA kind probes,
                    // unmetered queued manifest or second executor exists.
                    let cancel = Arc::new(cpu_executor::Cancel::default());
                    let mut lease =
                        resource_gate::acquire(&self.heavy, &self.research_memory, 256, &cancel)
                            .await?;
                    let lookup = job_id.clone();
                    let selection = cursor.clone();
                    let service = self.clone();
                    let prepared = self
                        .cpu
                        .run(cancel.clone(), move |_| {
                            service.prepare_result(&lookup, view, selection.as_deref())
                        })
                        .await?;
                    lease
                        .extend_memory(&self.research_memory, prepared.export_mib, &cancel)
                        .await?;
                    let _lease = lease;
                    let service = self.clone();
                    return self
                        .cpu
                        .run(cancel, move |_| {
                            // A memory upgrade or another queued CPU turn
                            // can overlap retention on the second heavy
                            // slot. Never project a stale catalog receipt.
                            service.validate_prepared_job(&prepared)?;
                            service.result_page_prepared(job_id, cursor, limit, view, prepared)
                        })
                        .await
                        .map_err(Into::into);
                }
                let service = self.clone();
                self.cpu
                    .run(Default::default(), move |_| {
                        service.result_page(job_id, cursor, limit, view)
                    })
                    .await
            }
            other => return self.submit(other).await,
        };
        result.map_err(Into::into)
    }
}

fn publish_replay(
    store: &ResearchArtifactStore,
    result: &replay::ReplayResult,
    dataset: &str,
    publication: ReplayPublication<'_>,
    cancel: &impl Fn() -> bool,
) -> Result<String, String> {
    let ReplayPublication {
        grid,
        graph_oos,
        experiment,
        graph_signal,
        economic_audit,
        producer,
    } = publication;
    let mut trade_pages = Vec::new();
    let mut curve_pages = Vec::new();
    for chunk in result.trades.chunks(50) {
        if cancel() {
            return Err("CANCELLED".into());
        }
        trade_pages.push(
            ArtifactId::try_from(store.publish_evidence(&chunk).map_err(|e| e.to_string())?.0)
                .map_err(|e| e.to_string())?,
        );
    }
    for chunk in result.equity.chunks(4096) {
        if cancel() {
            return Err("CANCELLED".into());
        }
        curve_pages.push(
            ArtifactId::try_from(store.publish_evidence(&chunk).map_err(|e| e.to_string())?.0)
                .map_err(|e| e.to_string())?,
        );
    }
    let manifest = ReplayManifest {
        summary: result.summary.clone(),
        dataset_hash: result.dataset_hash.clone(),
        hash: result.hash.clone(),
        code_version: result.code_version.clone(),
        dataset_artifact: ArtifactId::try_from(dataset).map_err(|e| e.to_string())?,
        experiment_artifact: experiment
            .map(ArtifactId::try_from)
            .transpose()
            .map_err(|e| e.to_string())?,
        economic_audit,
        producer: producer.cloned(),
        grid,
        trade_pages,
        equity_curve_pages: curve_pages,
        total_equity_points: result.equity.len(),
        total_trades: result.trades.len(),
        graph_oos,
        graph_signal: graph_signal.cloned(),
    };
    Ok(store
        .publish_evidence(&manifest)
        .map_err(|e| e.to_string())?
        .0)
}
impl AnalyticsService {
    /// Read-only measured SHA payload occupancy; excluded SQLite, logs and
    /// filesystem allocation overhead are declared rather than hidden.
    fn retention_storage_stats(&self) -> RetentionStorageStats {
        match self.artifacts.storage_stats() {
            Ok(stats) => RetentionStorageStats::available(stats, &self.orphan_sweep),
            Err(error) => {
                tracing::warn!(reason = %error, "research SHA storage occupancy unavailable");
                // Storage diagnostics cannot prevent startup or read-only
                // research; publication itself still fails closed on an
                // inventory error and cannot evade the byte quota.
                RetentionStorageStats::unavailable(&self.orphan_sweep)
            }
        }
    }
    /// Reconcile only canonical Research-owned evidence files, synchronously
    /// before `AnalyticsService` is available to external callers. Unlike a
    /// live mark/sweep, no writer can be between a SHA publication and its
    /// catalog reference while this startup-only traversal runs.
    ///
    /// A complete bounded inventory and a complete bounded retained-root
    /// reachability proof are required before the FIRST deletion. If either
    /// exceeds its budget, no file or catalog row is changed. `source-cache`
    /// binary snapshots are deliberately outside this collector's ownership.
    fn reclaim_startup_orphans(&self) -> Result<usize, String> {
        const MAX_ROOTS: usize = 8_192;
        const MAX_EVIDENCE_FILES: usize = 8_192;
        const MAX_DELETIONS: usize = 128;
        const MAX_STARTUP_VERIFY_BYTES: u64 = 64 * 1024 * 1024;

        let _lease = self.jobs.begin_retention()?;
        // One per-node read proves mandatory typed dependencies and protects
        // all existing nested SHA evidence. Do not reread the same graph in
        // separate generic/typed passes: both proofs share one visited set.
        let mut scan = ShaReachabilityScan::default();
        let mut reachable = std::collections::BTreeSet::new();
        let mut scanned_roots = 0usize;
        {
            let mut mode = ShaWalk::Startup(&mut scan);
            let mut cursor: Option<String> = None;
            loop {
                let roots = self.jobs.artifact_roots_page(cursor.as_deref(), 64)?;
                if roots.is_empty() {
                    break;
                }
                scanned_roots += roots.len();
                if scanned_roots > MAX_ROOTS {
                    return Err("RESEARCH_ORPHAN_ROOT_SCAN_LIMIT".into());
                }
                for root in &roots {
                    self.artifact_graph_bounded(root, &mut reachable, 0, &mut mode)?;
                }
                cursor = roots.last().cloned();
                if roots.len() < 64 {
                    break;
                }
            }
        }
        // The store enforces canonical `<sha256>.json` filenames, excludes
        // symlinks, and inventories the complete bounded directory in one
        // ordered snapshot. No partial inventory may authorize deletion.
        let mut guard = self
            .artifacts
            .begin_evidence_collection()
            .map_err(|e| e.to_string())?;
        let files = guard
            .inventory_evidence(MAX_EVIDENCE_FILES)
            .map_err(|e| e.to_string())?;
        let mut orphans = Vec::new();
        for id in &files {
            if !reachable.contains(id) && orphans.len() < MAX_DELETIONS {
                // The file path is constructed only after the store has
                // validated its canonical SHA identity and file type.
                // Avoid unbounded reads while verifying immutable bytes.
                let filename = id
                    .strip_prefix("sha256:")
                    .ok_or("RESEARCH_ORPHAN_INVALID_ID")?;
                let path = self
                    .artifacts
                    .evidence_dir()
                    .join(format!("{filename}.json"));
                let metadata = std::fs::symlink_metadata(&path)
                    .map_err(|_| "RESEARCH_ORPHAN_EVIDENCE_MISSING")?;
                if !metadata.file_type().is_file() {
                    return Err("RESEARCH_ORPHAN_EVIDENCE_UNSAFE".into());
                }
                scan.verified_bytes = scan
                    .verified_bytes
                    .checked_add(metadata.len())
                    .filter(|sum| *sum <= MAX_STARTUP_VERIFY_BYTES)
                    .ok_or("RESEARCH_ORPHAN_READ_BUDGET")?;
                self.artifacts
                    .read_evidence(id)
                    .map_err(|_| "RESEARCH_ORPHAN_EVIDENCE_CORRUPT")?;
                orphans.push(id.clone());
            }
        }
        for id in &orphans {
            guard.remove_evidence(id).map_err(|e| e.to_string())?;
        }
        Ok(orphans.len())
    }

    /// Seven-day default retention. Active jobs protect their complete working set.
    pub fn apply_retention(&self, now_ms: u64) -> Result<usize, String> {
        match self.collect_retention(now_ms, 128, false) {
            Ok(report) => Ok(report.collected_jobs),
            // Startup and test compatibility: never collect while work runs.
            Err(reason) if reason == "RESEARCH_RETENTION_ACTIVE_JOBS" => Ok(0),
            // A very old or unusually large catalog must not turn a safe
            // reclamation budget into a Research availability failure.
            // Explicit collect still receives the typed refusal, and no
            // candidate is retired when the graph scan exceeds its budget.
            Err(reason)
                if matches!(
                    reason.as_str(),
                    "RESEARCH_RETENTION_ROOT_SCAN_LIMIT"
                        | "RESEARCH_RETENTION_GRAPH_NODE_LIMIT"
                        | "RESEARCH_RETENTION_GRAPH_DEPTH_LIMIT"
                        | "RESEARCH_RETENTION_JSON_SCAN_LIMIT"
                        | "RESEARCH_RETENTION_READ_BUDGET"
                        | "RESEARCH_RETENTION_INVALID_ID"
                        | "RESEARCH_RETENTION_RETAINED_EVIDENCE_INVALID"
                        | "RESEARCH_RETENTION_EVIDENCE_UNSAFE"
                        | "RESEARCH_RETENTION_EVIDENCE_STAT_FAILED"
                ) =>
            {
                tracing::warn!(reason_code = %reason, "research startup retention safely deferred");
                Ok(0)
            }
            Err(reason) => Err(reason),
        }
    }
    /// Bounded, Research-only mark/sweep. The SQLite admission/commit lease
    /// fences concurrent publication, pinning and new submissions for the
    /// complete graph walk and subsequent immutable file deletion.
    fn collect_retention(
        &self,
        now_ms: u64,
        limit: usize,
        dry_run: bool,
    ) -> Result<RetentionCollectionReceipt, String> {
        if !(1..=128).contains(&limit) {
            return Err("RESEARCH_RETENTION_LIMIT:1..128".into());
        }
        let _lease = self.jobs.begin_retention()?;
        // A bounded SQL candidate page, not a full historical jobs snapshot.
        // Keep shared evidence safe when a root is pinned or still referenced.
        let cutoff = now_ms.saturating_sub(7 * 86400000);
        let expired = self.jobs.retention_candidates(cutoff, limit)?;
        let counts =
            self.collect_retention_candidates(&expired, dry_run, jobs::ResultRetirement::Age)?;
        Ok(RetentionCollectionReceipt::new(
            dry_run,
            limit,
            counts,
            self.jobs.retention_stats()?,
            self.retention_storage_stats(),
        ))
    }

    /// No legacy result reader is involved in retirement. Only the immutable
    /// result header and exact catalog identity authorize the existing collector.
    fn retire_obsolete_market(&self) -> Result<RetentionCollectionCounts, String> {
        #[derive(serde::Deserialize)]
        struct MarketIdentity {
            kind: String,
            schema: Option<String>,
            job_id: String,
        }

        let _lease = self.jobs.begin_retention()?;
        let mut selected = Vec::new();
        let mut bytes_read = 0u64;
        for job in self.jobs.market_retention_candidates()? {
            let artifact = job.artifact.as_deref().ok_or("RESEARCH_ARTIFACT_MISSING")?;
            let address =
                ArtifactId::try_from(artifact).map_err(|_| "RESEARCH_RETENTION_INVALID_ID")?;
            let bytes = self
                .artifacts
                .read_evidence_bounded(&address, 8 * 1024 * 1024)
                .map_err(|_| "RESEARCH_RETENTION_RETAINED_EVIDENCE_INVALID")?;
            bytes_read = bytes_read
                .checked_add(bytes.len() as u64)
                .filter(|value| *value <= 64 * 1024 * 1024)
                .ok_or("RESEARCH_RETENTION_READ_BUDGET")?;
            let identity: MarketIdentity = serde_json::from_slice(&bytes)
                .map_err(|_| "RESEARCH_RETENTION_RETAINED_EVIDENCE_INVALID")?;
            if identity.kind != "market" || identity.job_id != job.id {
                return Err("RESEARCH_RETENTION_MARKET_IDENTITY_MISMATCH".into());
            }
            match identity.schema.as_deref() {
                Some(market::MARKET_RESULT_SCHEMA) => continue,
                // The retired Market contract had no root schema. An unknown
                // explicit schema is not authority to delete a future result.
                None => {}
                Some(_) => return Err("MARKET_RESULT_SCHEMA_UNSUPPORTED".into()),
            }
            if job.pinned || job.decision_artifact.is_some() {
                return Err("RESEARCH_RETENTION_OBSOLETE_MARKET_PROTECTED".into());
            }
            selected.push(job);
            if selected.len() > 128 {
                return Err("RESEARCH_RETENTION_OBSOLETE_MARKET_LIMIT".into());
            }
        }
        self.collect_retention_candidates(
            &selected,
            false,
            jobs::ResultRetirement::ObsoleteMarketContract,
        )
    }

    /// One dependency-safe collector for age expiry and obsolete contracts.
    /// The caller holds the exclusive catalog retention lease.
    fn collect_retention_candidates(
        &self,
        expired: &[jobs::Job],
        dry_run: bool,
        cause: jobs::ResultRetirement,
    ) -> Result<RetentionCollectionCounts, String> {
        if expired.is_empty() {
            return Ok(RetentionCollectionCounts::default());
        }
        let expired_roots = expired
            .iter()
            .flat_map(|j| {
                [j.artifact.clone(), j.decision_artifact.clone()]
                    .into_iter()
                    .flatten()
            })
            .collect::<std::collections::BTreeSet<_>>();
        // The candidates alone define a bounded garbage set. Scan current
        // reference roots in small indexed pages; never materialize every job
        // or every historical artifact in memory just to expire one result.
        let mut garbage = std::collections::BTreeSet::new();
        for root in &expired_roots {
            self.artifact_graph(root, &mut garbage)?;
        }
        // Bounded reachability: a single shared set avoids repeated SHA I/O
        // for descendants held by several live jobs, while the root-page
        // ceiling prevents an unbounded full-catalog scan on a large root.
        let mut protected = std::collections::BTreeSet::new();
        let mut protected_scan = ShaReachabilityScan::default();
        let mut protected_walk = ShaWalk::Protected(&mut protected_scan);
        let mut scanned_roots = 0usize;
        let mut cursor: Option<String> = None;
        loop {
            let roots = self.jobs.artifact_roots_page(cursor.as_deref(), 64)?;
            if roots.is_empty() {
                break;
            }
            scanned_roots += roots.len();
            if scanned_roots > 8_192 {
                return Err("RESEARCH_RETENTION_ROOT_SCAN_LIMIT".into());
            }
            for root in &roots {
                let retiring_refs = expired
                    .iter()
                    .filter(|job| {
                        job.artifact.as_deref() == Some(root)
                            || job.decision_artifact.as_deref() == Some(root)
                    })
                    .count() as u64;
                // The same content-addressed artifact can be owned by
                // multiple jobs. Retiring one must not delete a live twin.
                if self.jobs.artifact_reference_count(root)? > retiring_refs {
                    self.artifact_graph_bounded(root, &mut protected, 0, &mut protected_walk)?;
                }
            }
            cursor = roots.last().cloned();
            if roots.len() < 64 {
                break;
            }
        }
        garbage.retain(|id| !protected.contains(id));
        if !dry_run {
            // Mark jobs expired FIRST. Crashing before file deletion can leak
            // collectable files, but never leave an accepted job referring to
            // a deleted immutable result.
            for job in expired {
                let artifact = job.artifact.as_deref().ok_or("RESEARCH_ARTIFACT_MISSING")?;
                self.jobs
                    .retire_terminal_artifact(&job.id, artifact, cause)?;
            }
            for id in &garbage {
                self.artifacts
                    .remove_evidence(id)
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(RetentionCollectionCounts {
            expired_jobs: expired.len(),
            collected_jobs: if dry_run { 0 } else { expired.len() },
            planned_artifacts: garbage.len(),
            removed_artifacts: if dry_run { 0 } else { garbage.len() },
            examined_catalog_roots: scanned_roots,
        })
    }
    fn artifact_graph(
        &self,
        id: &str,
        seen: &mut std::collections::BTreeSet<String>,
    ) -> Result<(), String> {
        let mut walk = ShaWalk::Expired;
        self.artifact_graph_bounded(id, seen, 0, &mut walk)
    }
    fn artifact_graph_bounded(
        &self,
        id: &str,
        seen: &mut std::collections::BTreeSet<String>,
        depth: usize,
        walk: &mut ShaWalk<'_>,
    ) -> Result<(), String> {
        if depth > 96 {
            return Err(walk.failure(
                "RESEARCH_ORPHAN_GRAPH_DEPTH_LIMIT",
                "RESEARCH_RETENTION_GRAPH_DEPTH_LIMIT",
            ));
        }
        if seen.contains(id) {
            return Ok(());
        }
        if seen.len() >= 65_536 {
            return Err(walk.failure(
                "RESEARCH_ORPHAN_GRAPH_NODE_LIMIT",
                "RESEARCH_RETENTION_GRAPH_NODE_LIMIT",
            ));
        }
        let startup = walk.is_startup();
        if let Some(scan) = walk.generic_scan() {
            // Catalog roots can predate current validation. Never build a
            // candidate path from unchecked catalog or JSON text.
            let valid = id.strip_prefix("sha256:").is_some_and(|hex| {
                hex.len() == 64
                    && hex
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            });
            if !valid {
                return Err(if startup {
                    "RESEARCH_ORPHAN_INVALID_ID"
                } else {
                    "RESEARCH_RETENTION_INVALID_ID"
                }
                .into());
            }
            let path = self
                .artifacts
                .evidence_dir()
                .join(format!("{}.json", &id[7..]));
            let metadata = std::fs::symlink_metadata(&path).map_err(|_| {
                if startup {
                    "RESEARCH_ORPHAN_RETAINED_EVIDENCE_INVALID"
                } else {
                    "RESEARCH_RETENTION_RETAINED_EVIDENCE_INVALID"
                }
            })?;
            if !metadata.file_type().is_file() {
                return Err(if startup {
                    "RESEARCH_ORPHAN_RETAINED_EVIDENCE_INVALID"
                } else {
                    "RESEARCH_RETENTION_RETAINED_EVIDENCE_INVALID"
                }
                .into());
            }
            scan.verified_bytes = scan
                .verified_bytes
                .checked_add(metadata.len())
                .filter(|sum| *sum <= 64 * 1024 * 1024)
                .ok_or(if startup {
                    "RESEARCH_ORPHAN_READ_BUDGET"
                } else {
                    "RESEARCH_RETENTION_READ_BUDGET"
                })?;
        }
        let value: Value = self.artifacts.read_evidence_json(id).map_err(|error| {
            if startup {
                "RESEARCH_ORPHAN_RETAINED_EVIDENCE_INVALID".into()
            } else if matches!(&*walk, ShaWalk::Protected(_)) {
                "RESEARCH_RETENTION_RETAINED_EVIDENCE_INVALID".into()
            } else {
                error.to_string()
            }
        })?;
        seen.insert(id.into());
        // Broad references protect retained and startup evidence only. The
        // expired garbage pass stays typed-only: a future JSON extension may
        // protect a file but cannot newly authorize its deletion.
        let mut generic_links = std::collections::BTreeSet::new();
        if let Some(scan) = walk.generic_scan() {
            let mut stack = vec![&value];
            while let Some(node) = stack.pop() {
                scan.json_values = scan.json_values.checked_add(1).ok_or(if startup {
                    "RESEARCH_ORPHAN_JSON_SCAN_LIMIT"
                } else {
                    "RESEARCH_RETENTION_JSON_SCAN_LIMIT"
                })?;
                if scan.json_values > 1_048_576 {
                    return Err(if startup {
                        "RESEARCH_ORPHAN_JSON_SCAN_LIMIT"
                    } else {
                        "RESEARCH_RETENTION_JSON_SCAN_LIMIT"
                    }
                    .into());
                }
                match node {
                    Value::Array(items) => stack.extend(items),
                    Value::Object(items) => stack.extend(items.values()),
                    Value::String(candidate) => {
                        let Some(hex) = candidate.strip_prefix("sha256:") else {
                            continue;
                        };
                        if hex.len() != 64
                            || !hex
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                            || !generic_links.insert(candidate.clone())
                        {
                            continue;
                        }
                        let path = self.artifacts.evidence_dir().join(format!("{hex}.json"));
                        match std::fs::symlink_metadata(path) {
                            Ok(meta) if meta.file_type().is_file() => {}
                            Ok(_) => {
                                return Err(if startup {
                                    "RESEARCH_ORPHAN_EVIDENCE_UNSAFE"
                                } else {
                                    "RESEARCH_RETENTION_EVIDENCE_UNSAFE"
                                }
                                .into());
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                generic_links.remove(candidate);
                            }
                            Err(_) => {
                                return Err(if startup {
                                    "RESEARCH_ORPHAN_EVIDENCE_STAT_FAILED"
                                } else {
                                    "RESEARCH_RETENTION_EVIDENCE_STAT_FAILED"
                                }
                                .into());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        for key in [
            "trade_pages",
            "equity_curve_pages",
            "chunks",
            "row_pages",
            "instrument_artifacts",
            "variant_artifacts",
        ] {
            if let Some(ids) = value.get(key).and_then(Value::as_array) {
                for child in ids.iter().filter_map(Value::as_str) {
                    self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
                }
            }
        }
        // Market row pages are arrays, not object manifests. Their nested
        // capture references must be traversed or retention can erase source
        // witnesses of a still-pinned/referenced completed market result.
        let rows = value
            .as_array()
            .or_else(|| value.get("rows").and_then(Value::as_array));
        if let Some(rows) = rows {
            for row in rows {
                if let Some(captures) = row.get("source_captures").and_then(Value::as_object) {
                    for capture in captures.values() {
                        if let Some(child) =
                            capture.get("evidence_artifact").and_then(Value::as_str)
                        {
                            self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
                        }
                    }
                }
            }
        }
        for key in [
            "dataset_artifact",
            "result_artifact",
            "experiment_artifact",
            "previous_decision_artifact",
            "graph_grid_input",
            "grid_input_artifact",
            "selection_artifact",
            "source_grid_artifact",
            "source_cost_stress_artifact",
            "source_oos_cost_stress_artifact",
            "train_result_artifact",
            "oos_result_artifact",
            "gate_decisions_artifact",
        ] {
            if let Some(child) = value.get(key).and_then(Value::as_str) {
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        // A sensitivity root owns up to eight independently verified
        // walk-forward results, each with its own sample and source roots.
        // The two-level reachable graph is essential to pinned/retained jobs.
        if value["kind"] == "pair_return_sensitivity" {
            let cases = value["cases"]
                .as_array()
                .filter(|cases| (1..=8).contains(&cases.len()))
                .ok_or("PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID")?;
            for case in cases {
                let child = case["result_artifact"]
                    .as_str()
                    .ok_or("PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID")?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        // Multi-period descriptive reports own every SHA-bound temporal
        // source and its full transitive GraphGrid/train/OOS provenance.
        if value["kind"] == "graph_grid_oos_multi_period_robustness" {
            let sources = value["sources"]
                .as_array()
                .filter(|rows| (2..=8).contains(&rows.len()))
                .ok_or("GRAPH_GRID_OOS_MULTI_PERIOD_RESULT_MANIFEST_INVALID")?;
            for source in sources {
                let child = source["result_artifact"]
                    .as_str()
                    .ok_or("GRAPH_GRID_OOS_MULTI_PERIOD_RESULT_MANIFEST_INVALID")?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "graph_grid_anchor_transfer" {
            let anchor = value["anchor"]["result_artifact"]
                .as_str()
                .ok_or("GRAPH_GRID_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?;
            self.artifact_graph_bounded(anchor, seen, depth + 1, walk)?;
            let targets = value["targets"]
                .as_array()
                .filter(|rows| (1..=8).contains(&rows.len()))
                .ok_or("GRAPH_GRID_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?;
            for source in targets {
                let child = source["result_artifact"]
                    .as_str()
                    .ok_or("GRAPH_GRID_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "event_study" {
            let source = &value["source"];
            let child = source
                .get("experiment_artifact")
                .unwrap_or(&source["dataset_artifact"])
                .as_str()
                .ok_or("EVENT_STUDY_RESULT_MANIFEST_INVALID")?;
            self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
        }
        if value["kind"] == "multivariate_study" {
            let sources = value["sources"]
                .as_object()
                .filter(|sources| (1..=MAX_MULTIVARIATE_PORTS).contains(&sources.len()))
                .ok_or("MULTIVARIATE_RESULT_MANIFEST_INVALID")?;
            for source in sources.values() {
                let evidence = &source["source"];
                let child = evidence
                    .get("experiment_artifact")
                    .unwrap_or(&evidence["dataset_artifact"])
                    .as_str()
                    .ok_or("MULTIVARIATE_RESULT_MANIFEST_INVALID")?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "dated_backtest" {
            let root: dated_backtest::DatedRoot =
                serde_json::from_value(value.clone()).map_err(|_| "DATED_RESULT_INVALID")?;
            for child in root.source_ids() {
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "mixed_backtest" {
            let mut total = 0;
            for (product, field) in [
                ("linear", "experiment_artifact"),
                ("spot", "dataset_artifact"),
            ] {
                let sources = value["sources"][product]
                    .as_array()
                    .filter(|sources| (1..=MAX_MULTIVARIATE_PORTS).contains(&sources.len()))
                    .ok_or("MIXED_RESULT_MANIFEST_INVALID")?;
                total += sources.len();
                if total > MAX_MULTIVARIATE_PORTS {
                    return Err("MIXED_RESULT_MANIFEST_INVALID".into());
                }
                for source in sources {
                    let child = source[field]
                        .as_str()
                        .ok_or("MIXED_RESULT_MANIFEST_INVALID")?;
                    self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
                }
            }
        }
        if value["kind"] == "linear_backtest" {
            let sources = value["sources"]
                .as_array()
                .filter(|sources| (1..=MAX_MULTIVARIATE_PORTS).contains(&sources.len()))
                .ok_or("LINEAR_RESULT_MANIFEST_INVALID")?;
            for source in sources {
                let child = source["experiment_artifact"]
                    .as_str()
                    .ok_or("LINEAR_RESULT_MANIFEST_INVALID")?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "basket_backtest" {
            let sources = value["sources"]
                .as_array()
                .filter(|sources| (1..=MAX_MULTIVARIATE_PORTS).contains(&sources.len()))
                .ok_or("BASKET_RESULT_MANIFEST_INVALID")?;
            for source in sources {
                let child = source["dataset_artifact"]
                    .as_str()
                    .ok_or("BASKET_RESULT_MANIFEST_INVALID")?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "hypothesis_family" {
            let members = value["members"]
                .as_array()
                .filter(|members| (2..=MAX_HYPOTHESIS_FAMILY_MEMBERS).contains(&members.len()))
                .ok_or("HYPOTHESIS_FAMILY_RESULT_INVALID")?;
            for member in members {
                let child = member["result_artifact"]
                    .as_str()
                    .ok_or("HYPOTHESIS_FAMILY_RESULT_INVALID")?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "hypothesis_study" {
            let sources = value["condition_sources"]
                .as_object()
                .filter(|sources| (1..=MAX_MULTIVARIATE_PORTS).contains(&sources.len()))
                .ok_or("HYPOTHESIS_RESULT_MANIFEST_INVALID")?;
            for source in sources
                .values()
                .chain(std::iter::once(&value["outcome_source"]))
            {
                let child = source
                    .get("experiment_artifact")
                    .unwrap_or(&source["dataset_artifact"])
                    .as_str()
                    .ok_or("HYPOTHESIS_RESULT_MANIFEST_INVALID")?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        // A two-port descriptive result owns both source datasets. Retention
        // and pinned-job reachability must not silently drop either immutable
        // side merely because the manifest keeps them under named ports.
        if value["kind"] == "joint_series"
            || value["kind"] == "joint_graph"
            || value["kind"] == "portfolio_backtest"
            || value["kind"] == "joint_gate_portfolio_backtest"
            || value["kind"] == "portfolio_validation"
            || value["kind"] == "pair_return_residual"
            || value["kind"] == "pair_return_walk_forward"
            || value["kind"] == "pair_return_sensitivity"
            || value["kind"] == "pair_return_lagged_ols"
        {
            let missing_port_reason = match value["kind"].as_str() {
                Some("joint_graph") => "JOINT_GRAPH_RESULT_MANIFEST_INVALID",
                Some("portfolio_backtest") => "PORTFOLIO_RESULT_MANIFEST_INVALID",
                Some("joint_gate_portfolio_backtest") => {
                    "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID"
                }
                Some("portfolio_validation") => "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID",
                Some("pair_return_residual") => "PAIR_RESIDUAL_RESULT_MANIFEST_INVALID",
                Some("pair_return_walk_forward") => "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID",
                Some("pair_return_sensitivity") => "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID",
                Some("pair_return_lagged_ols") => "PAIR_LAGGED_RESULT_MANIFEST_INVALID",
                _ => "JOINT_RESULT_MANIFEST_INVALID",
            };
            for side in ["primary", "secondary"] {
                let child = value
                    .pointer(&format!("/{side}/dataset_artifact"))
                    .and_then(Value::as_str)
                    .ok_or(missing_port_reason)?;
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "portfolio_validation" {
            let children = value["fold_artifacts"]
                .as_array()
                .filter(|rows| (2..=4).contains(&rows.len()))
                .ok_or("PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID")?;
            for child in children {
                let id = child
                    .as_str()
                    .ok_or("PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID")?;
                self.artifact_graph_bounded(id, seen, depth + 1, walk)?;
            }
        }
        if value["kind"] == "portfolio_anchor_transfer" {
            let anchor = value["anchor"]["result_id"]
                .as_str()
                .ok_or("PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?;
            self.artifact_graph_bounded(anchor, seen, depth + 1, walk)?;
            let periods = value["computed"]["targets"]
                .as_array()
                .filter(|rows| (2..=4).contains(&rows.len()))
                .ok_or("PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?;
            for target in periods {
                for side in ["primary", "secondary"] {
                    let source = target[side]["dataset_artifact"]
                        .as_str()
                        .ok_or("PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?;
                    self.artifact_graph_bounded(source, seen, depth + 1, walk)?;
                }
            }
            let leaves = value["target_artifacts"]
                .as_array()
                .filter(|rows| rows.len() == periods.len())
                .ok_or("PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?;
            for leaf in leaves {
                self.artifact_graph_bounded(
                    leaf.as_str()
                        .ok_or("PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID")?,
                    seen,
                    depth + 1,
                    walk,
                )?;
            }
        }
        // Dated roots have explicit typed reference/delivery ancestry.
        // Never treat their dataset digest as an artifact reference.
        if value["kind"] == "dated_source" {
            let root: dated_sources::SourceRoot = serde_json::from_value(value.clone())
                .map_err(|_| "FUTURES_SOURCE_RESULT_INVALID")?;
            self.artifact_graph_bounded(root.artifact_id().as_str(), seen, depth + 1, walk)?;
        }
        if value["schema"] == dated_sources::DATASET_SCHEMA {
            let source: dated_sources::DatedDataset =
                serde_json::from_value(value.clone()).map_err(|_| "FUTURES_DATASET_INVALID")?;
            for child in source.capture_ids() {
                self.artifact_graph_bounded(child.as_str(), seen, depth + 1, walk)?;
            }
        }
        if value["schema"] == "okx.research.dated-delivery-capture/v1" {
            let capture: okx_research::economics::futures::source::DeliveryCapture =
                serde_json::from_value(value.clone())
                    .map_err(|_| "FUTURES_DELIVERY_CAPTURE_INVALID")?;
            self.artifact_graph_bounded(
                capture.reference_capture_artifact().as_str(),
                seen,
                depth + 1,
                walk,
            )?;
        }
        for key in ["reference_capture_artifact", "funding_capture_artifact"] {
            if let Some(child) = value
                .pointer(&format!("/economic_basis/{key}"))
                .and_then(Value::as_str)
            {
                self.artifact_graph_bounded(child, seen, depth + 1, walk)?;
            }
        }
        // Always validate typed semantics before following generic links.
        // A legacy field cannot mark a malformed known manifest as healthy.
        for child in generic_links {
            self.artifact_graph_bounded(&child, seen, depth + 1, walk)?;
        }
        Ok(())
    }
    pub fn pin_job(&self, id: &str, pinned: bool) -> Result<(), String> {
        self.jobs.pin(id, pinned)
    }
}
#[cfg(test)]
#[path = "tests/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/artifact_job_fixtures.rs"]
pub(crate) mod artifact_job_fixtures;

#[cfg(test)]
#[path = "tests/pinned_replay.rs"]
mod pinned_replay;

#[cfg(test)]
#[path = "tests/retention_e2.rs"]
mod retention_e2_tests;
#[cfg(test)]
#[path = "tests/retention.rs"]
mod retention_tests;

#[cfg(test)]
#[path = "tests/joint_gate_portfolio.rs"]
mod joint_gate_portfolio_tests;
#[cfg(test)]
#[path = "tests/portfolio_backtest.rs"]
mod portfolio_backtest_tests;

#[cfg(test)]
#[path = "tests/portfolio_validation.rs"]
mod portfolio_validation_tests;

#[cfg(test)]
#[path = "tests/portfolio_anchor_transfer.rs"]
mod portfolio_anchor_transfer_tests;

#[cfg(test)]
#[path = "tests/joint_analysis.rs"]
mod joint_analysis_tests;

#[cfg(test)]
#[path = "tests/joint_graph.rs"]
mod joint_graph_tests;

#[cfg(test)]
#[path = "tests/graph_grid.rs"]
mod graph_grid_tests;

#[cfg(test)]
#[path = "tests/graph_grid_cost_stress.rs"]
mod graph_grid_cost_stress_tests;

#[cfg(test)]
#[path = "tests/graph_grid_oos_cost_stress.rs"]
mod graph_grid_oos_cost_stress_tests;

#[cfg(test)]
#[path = "tests/graph_grid_oos_temporal_attribution.rs"]
mod graph_grid_oos_temporal_attribution_tests;

#[cfg(test)]
#[path = "tests/graph_grid_oos_multi_period.rs"]
mod graph_grid_oos_multi_period_tests;

#[cfg(test)]
#[path = "tests/graph_grid_anchor_transfer.rs"]
mod graph_grid_anchor_transfer_tests;

#[cfg(test)]
#[path = "tests/graph_grid_selection.rs"]
mod graph_grid_selection_tests;

#[cfg(test)]
#[path = "tests/pair_residual.rs"]
mod pair_residual_tests;

#[cfg(test)]
#[path = "tests/pair_walk_forward.rs"]
mod pair_walk_forward_tests;

#[cfg(test)]
#[path = "tests/pair_p1a3c3.rs"]
mod pair_p1a3c3_tests;

fn with_universe_page(
    mut result: Value,
    page: Option<&crate::public_catalog::UniversePage>,
) -> Result<Value, String> {
    if let Some(page) = page {
        result
            .as_object_mut()
            .ok_or("INVALID_MARKET_RESULT")?
            .insert(
                "universe_page".into(),
                serde_json::to_value(page).map_err(|e| e.to_string())?,
            );
    }
    Ok(result)
}

#[cfg(test)]
#[path = "tests/universe_artifact_tests.rs"]
mod universe_artifact_tests;

fn research_capabilities() -> Value {
    // Report only what the current public product can actually execute.
    // HistoricalObserved remains unavailable until authenticated historical
    // venue mechanics + fees are captured, not merely a validation enum.
    let contracts = okx_analysis::query_plan::series_operation_contracts();
    let supported_operators = contracts
        .iter()
        .filter(|contract| contract.graph_backtest_supported)
        .map(|contract| contract.op)
        .collect::<Vec<_>>();
    let unavailable_operators = contracts
        .iter()
        .filter(|contract| !contract.graph_backtest_supported)
        .map(|contract| contract.op)
        .collect::<Vec<_>>();
    let supported_sources = okx_analysis::query_plan::series_source_contracts()
        .into_iter()
        .filter(|contract| contract.graph_backtest_supported)
        .map(|contract| contract.id.as_str())
        .collect::<Vec<_>>();
    let graph_oos_split = replay::GraphOosSplit::Train70Holdout30;
    let graph_oos_selection = replay::GraphOosSelection::FixedGraphNoModelFitting;
    // Keep the capability catalogue in bounded json! expansions. The
    // established top-level manifest is intentionally broad; embedding the
    // multi-fold validation object directly exhausts serde_json's recursive
    // macro expansion limit during Windows Research compilation.
    // Compact discovery fits the existing 12-KiB Edge response envelope.
    // The precise executable shape, money assumptions and error codes live
    // in the typed Edge schema and docs/research-portfolio-validation.md.
    let portfolio_backtest_capabilities = json!({
        "action":"portfolio_backtest",
        "version":okx_research_protocol::analytics::PORTFOLIO_BACKTEST_VERSION,
        "validation_version":portfolio_validation::ROOT_SCHEMA,
        "validation":{
            "kind":"expanding_walk_forward",
            "train_fraction_bps":[5000,9000],
            "folds":[2,4],
            "candidates":[2,8],
            "train_min_bars":60,
            "train_only":true,
            "full_semantic_export":true,
        },
        "trading_authority":false,
    });
    json!({
        "schema":"okx.research.capabilities/v1",
        "quality":"fresh",
        "strategy_ids":["ema_cross_v1","ema_momentum_confirm_v1","close_breakout_v1"],
        "graph_backtest":{
            "action":"graph_backtest","version":"okx.graph-signal/v1",
            "input":"okx.market.composition/v1","sources":supported_sources,
            "pinned_input":{"kind":"pinned_dataset","schema":pinned_dataset::DATASET_SCHEMA,
                "product":"spot","historical_publication_verified":false},
            "execution":"registered_next_open_costs_funding_decimal_ledger",
            "supported_operators":supported_operators,
            "unavailable_operators":unavailable_operators,
            "max_steps":32,"max_result_steps":14,"signal_unit":"boolean_or_event",
            "missing_policies":["hold","flat"],"historical_observed":false,
            "oos":{"split":graph_oos_split,"selection":graph_oos_selection,
                "train_hash_independent_of_holdout":true,"test_ledger":"fresh_on_holdout",
                "holdout_causal_context":"closed_train_prefix_only"},
            "grid_selection":"none","trading_authority":false
        },
        "graph_grid":{
            "action":"graph_grid","version":"okx.research.graph-grid/v2",
            "prior_immutable_result_version":"okx.research.graph-grid/v1",
            "input":"sha256_pinned_spot_ohlcv",
            "graph":"checked_graph_signal_v1",
            "max_variants":okx_research_protocol::strategy_contract::MAX_GRAPH_GRID_VARIANTS,
            "max_overrides_per_variant":okx_research_protocol::strategy_contract::MAX_GRAPH_GRID_OVERRIDES,
            "override_fields":["period","threshold","factor","quantile_bps"],
            "max_aggregate_graph_cells":okx_research::graph_grid::MAX_GRAPH_GRID_DECLARED_CELLS,
            "max_materialized_bar_variant_rows":okx_research::graph_grid::MAX_GRAPH_GRID_RESULT_BAR_VARIANTS,
            "fragment":"versioned_inline_sha256_snapshot",
            "oos":"70_30; common_train_selection; variants_sha_bound_oos_comparison",
            "train_selection":{"policy":"sharpe_desc_turnover_asc_variant_id_asc",
                "common_window":"max_graph_warmup_to_70pct_split",
                "report_schema":"okx.research.graph-grid-train-selection/v1",
                "no_selection_on_insufficient_data":true,
                "manual_decision_remains_separate":true},
            "available_result_views":["summary","variants","export"],
            "batch_export_semantic_reexecution":"bounded_export_or_not_performed",
            "leaf_export":"bounded_reexecution_if_budget_allows",
            "historical_publication_verified":false,
            "trading_authority":false
        },
        "compare_results":{
            "action":"compare_results","version":"okx.research.graph-comparison/v1",
            "min_results":2,"max_results":8,
            "input":"immutable_pinned_graph_or_grid_leaves",
            "strict_common_basis":["dataset_artifact","dataset_hash","instrument",
                "timeframe_ms","holdout_range","train_end_ms","economic_basis",
                "costs","seed","code_version"],
            "outcomes":["comparable","not_comparable"],
            "selection":"descriptive_no_holdout_selection",
            "proof":"bounded_reexecution_or_not_verified",
            "side_effects":"none","trading_authority":false
        },
        "event_study":event_study::capabilities(),
        "joint_analysis":{
            "action":"joint_analysis",
            "version":okx_research_protocol::analytics::JOINT_ANALYSIS_VERSION,
            "input":"two_immutable_sha256_spot_ohlcv_source_ports",
            "join_policies":["exact_closed","last_completed"],
            "asof_max_age_ms_max":604800000_u64,
            "max_total_source_bars":1000000,
            "units":"native_price_kept_separate_return_pearson_dimensionless",
            "min_paired_returns_for_pearson":okx_strategy_core::joint_series::MIN_PAIRED_RETURNS_FOR_PEARSON,
            "pearson_policy":"same_timeframe_exact_close_only_no_cointegration_claim",
            "available_result_views":["summary","export"],
            "first_page_sample_rows_max":50,
            "historical_publication_verified":false,
            "data_mode":"counterfactual",
            "position_ledger":false,"trading_authority":false,"fx_conversion":false,
        },
        "joint_graph_study":{
            "action":"joint_graph_study",
            "version":okx_research_protocol::analytics::JOINT_GRAPH_STUDY_VERSION,
            "input":"two_immutable_sha256_spot_ohlcv_native_graph_ports",
            "graph_spec":"okx.graph-signal/v1_each_native_timeframe",
            "composition":"strict_null_boolean_and_or_after_causal_closed_join",
            "max_graph_steps_each":32,
            "max_combined_graph_cells":8000000,
            "max_total_source_bars":1000000,
            "join_policies":["exact_closed","last_completed"],
            "gates":["and","or"],
            "native_graph_missing_policy":"hold_required",
            "native_warmup":"each_independent_graph_on_own_closed_grid_before_join",
            "summary_native_warmup_fields":["primary_graph_native_warmup_bars","secondary_graph_native_warmup_bars"],
            "native_signal_unavailable":"null_during_native_warmup_or_missing_graph_value_never_converted_to_false",
            "joined_signal_unavailable":"null_on_unknown_typed_join_gap",
            "primary_and_secondary_signal_units":"boolean_or_event_only",
            "available_result_views":["summary","export"],
            "first_page_sample_rows_max":50,
            "historical_publication_verified":false,
            "data_mode":"counterfactual",
            "native_grid_indicators_before_join":true,
            "semantic_reexecution_verified":false,
            "model_next_open_replay":false,
            "position_ledger":false,"trading_authority":false,"fx_conversion":false,
        },
        "portfolio_backtest":portfolio_backtest_capabilities,
        "portfolio_anchor_transfer":{
            "version":portfolio_anchor_transfer::ROOT_SCHEMA,
            "targets":[2,4],"frozen":true,
            "trading_authority":false,
        },
        "pair_residual_study":{
            "action":"pair_residual_study",
            "version":okx_research_protocol::analytics::PAIR_RESIDUAL_STUDY_VERSION,
            "input":"two_immutable_sha256_spot_ohlcv_same_native_timeframe_ports",
            "output":"dimensionless_adjacent_simple_return_residual",
            "models":[
                "fixed_return_beta",
                "train_prefix_return_ols_v1",
                "train_prefix_return_ols_diagnostics_v1",
                "expanding_walk_forward_return_ols_v1",
                "sensitivity_walk_forward_v1",
                "lagged_return_ols_v1"
            ],
            "beta":"fixed_abs_le_1000_no_fit",
            "ols":"single_train_prefix_fit_frozen_holdout_no_future_leakage",
            "train_fraction_bps":{"min":5000,"max":9000,"example":7000},
            "train_min_valid_pairs":30,
            "train_ols_has_intercept":true,
            "train_ols_score":"holdout_only_with_frozen_coefficients",
            "sensitivity":{
                "max_configurations":PairResidualModel::MAX_SENSITIVITY_CONFIGS,
                "max_total_fold_bar_evaluations":PairResidualModel::MAX_TOTAL_FOLD_BAR_EVALUATIONS,
                "folds":{"min":PairResidualModel::MIN_WALK_FORWARD_FOLDS,"max":PairResidualModel::MAX_WALK_FORWARD_FOLDS},
                "comparison":"not_proven_distinct_train_and_holdout_clocks",
                "selection":"none",
                "case_evidence":"verified_walk_forward_child_result_selected_by_case_cursor",
                "case_cursor":"case:INDEX_zero_based_summary_only",
                "default_summary":"bounded_per_configuration_diagnostics_without_case_samples",
            },
            "lagged_return_ols":{
                "predictor_lag_bars":1,
                "predictor_close":"strictly_precedes_target_close_on_native_grid",
                "availability_basis":"closed_bar_order_not_exchange_publication_time",
                "raw_source_coverage_distinct_from_shifted_predictor_coverage":true,
                "live_forecast_verified":false,
                "no_silent_fill":true,
            },
            "beta_unit":"coefficient",
            "primary_return_unit":"ratio",
            "secondary_return_unit":"ratio",
            "residual_unit":"ratio",
            "join_policy":"exact_closed_only_no_asof_or_cross_timeframe_resampling",
            "missing":"null_on_bar_or_gap_no_fill",
            "max_total_source_bars":1000000,
            "available_result_views":["summary","export"],
            "first_page_sample_rows_max":50,
            "train_ols_sample_scope":"holdout_head_25_tail_25",
            "semantic_reexecution_verified":false,
            "historical_publication_verified":false,
            "data_mode":"counterfactual",
            "ols_estimation":"causal_frozen_train_prefix_single_predictor_only",
            "cointegration_claim":false,
            "price_spread":false,
            "position_ledger":false,"trading_authority":false,"fx_conversion":false,
        },
        "strategy_compositions":{"ema_momentum_confirm_v1":{"version":1,"kernels":["ema_cross_v1","close_momentum"],"parameters":"ema_fast_slow","warmup":"slow_closed_bars","disagreement":"flat","execution":"next_open_counterfactual"}},
        "strategy_definitions":{
            "ema_cross_v1":{"version":1,"parameters":{"fast":{"min":1,"max":999},"slow":{"min":2,"max":1000}},"constraint":"fast<slow","warmup":"slow_closed_bars"},
            "ema_momentum_confirm_v1":{"version":1,"parameters":{"fast":{"min":1,"max":999},"slow":{"min":2,"max":1000}},"constraint":"fast<slow","warmup":"slow_closed_bars"},
            "close_breakout_v1":{"version":1,"parameters":{"lookback":{"min":2,"max":1000}},"signal":"closed_price_vs_prior_lookback_closes","warmup":"lookback_closed_bars","execution":"next_open_counterfactual"}
        },
        "supported_data_modes":["counterfactual"],
        "unavailable_data_modes":[{"mode":"historical_observed",
            "reason_code":"HISTORICAL_RULES_AND_FEES_UNAVAILABLE"}],
        "timeframes_ms":[60000,180000,300000,900000,1800000,3600000,14400000,86400000],
        "limits":{"max_instruments":8,"max_bars_total":1000000,"max_grid_variants":64,
            "max_graph_grid_variants":okx_research_protocol::strategy_contract::MAX_GRAPH_GRID_VARIANTS,
            "research_memory_total_mib":budget::MEMORY_TOTAL_MIB,"memory_admission":"conservative_pre_source_shared",
            "max_result_page_rows":50,"max_heavy_concurrent_jobs":2},
        "resource_proof":{"memory_admission":"shared_estimated_mib_permit_lease_through_terminal_sql_attempt",
            "cancel_while_waiting":"both_heavy_and_memory_permits_released",
            "benchmark_process_memory":"windows_psapi_or_linux_procfs_rss_high_watermark",
            "benchmark_result_views":["summary","export"],
            "memory_measurement_scope":"whole_process_not_per_job_and_not_hard_enforcement",
            "other_platform_measurement":"not_evaluated",
            "stop_under_load":"two_actual_causal_grids_with_cooperative_cancel",
            "mcp_and_finance_under_load":"not_evaluated"},
        "ipc_isolation":{"scheduling":"shared_typed_command_lane_in_protocol_agent_and_worker",
            "critical_in_flight":okx_research_protocol::research_ipc::CRITICAL_IN_FLIGHT,
            "observation_in_flight":okx_research_protocol::research_ipc::OBSERVATION_IN_FLIGHT,
            "work_in_flight":okx_research_protocol::research_ipc::MAX_IN_FLIGHT,
            "critical_commands":["cancel","drain","shutdown"],
            "observation_commands":["explain","capabilities","status","list"],
            "read_only_observation":"no_venue_trade_or_finance_authority",
            "worker_ipc_under_saturated_work":"covered_by_real_child_process_test",
            "engine_and_finance_slo_under_load":"not_evaluated"},
        "result_views":["summary","trades","variants","equity","export"],
        "decisions":{"statuses":["accepted","rejected","deferred"],"single_experiment_only":true,"max_revisions":256,"max_annotation_json_bytes":6144,"trading_authority":false},
        "oos":{"grid_train_test_split":true,"selected_variant_from_train_only":true,
            "single_graph_train_holdout":true,"single_graph_optimization":false},
        "economics":{
            "replay_products":["spot","linear_swap"],
            "counterfactual_oracle":{"action":"economics","schema":"okx.research.economics/v1",
                "products":["spot","linear_swap","inverse_swap"],
                "option_policy":"blocked_without_explicit_valuation_model",
                "position_units":{"spot":"base_asset","linear_swap":"contracts",
                    "inverse_swap":"contracts"},
                "settlement_units":{"spot":"quote","linear_swap":"quote",
                    "inverse_swap":"base"},
                "input_basis":"caller_supplied_unverified_current_and_historical",
                "money":"exact_decimal_strings","max_cases":8,
                "independent_currency_totals":true,"fx_conversion":false,
                "cashflow_attribution":{"per_case":["gross","fees","funding","net"],
                    "identity":"gross_minus_fees_minus_signed_funding_equals_net",
                    "grouping":"same_settlement_currency_exact_no_fx",
                    "blocked_reason_counts":true,"signed_funding":true},
                "joint_portfolio_risk":false,"market_reads":false,"job_created":false,
                "trading_authority":false},
            "unsupported_products":["inverse_swap","option","unverified_contract"],
            "linear_contract_units":"base_asset_per_contract_with_quote_settlement_verified_from_current_reference",
            "replay_money_precision":"decimal_ledger_with_f64_price_inputs",
            "observed_funding":{
                "products":["linear_swap"],
                "settlement_join":"funding_event_at_preceding_closed_bar_end_no_forward_fill",
                "bar_observation_schema":"okx.research.funding-bar-observation/v1",
                "observation_semantics":"observed_zero_distinct_from_absent_settlement",
                "replay_arithmetic":"absent_settlement_contributes_zero_cashflow",
                "export_evidence":"capture_counts_and_every_replay_bar_projection_verified",
                "valuation_price":"candle_close_proxy_not_venue_mark_price",
                "historical_cadence_verified":false,
                "publication_time_verified":false,
                "expected_events":null,
                "max_event_gap_guard_ms":okx_research::economics::MAX_FUNDING_EVENT_GAP_MS,
                "source_capture":"normalized_realized_events_immutable_artifact"
            },
            "batch_aggregation":"independent_exact_pnl_totals_grouped_by_quote_currency_no_fx_no_portfolio_risk"
        },
        "source_evidence":{"closed_candles_only":true,"no_forward_fill":true,
            "linear_reference_capture":true,"funding_event_capture_when_requested":true}
    })
}

// One already-executable Research job lifecycle, not a second workflow DSL.
// The returned job_id selects status/result; the immutable job_id/result_id
// pair is the next step's source reference. Export is a result view.
fn research_job_lifecycle(submit_action: &str) -> Value {
    json!({
        "submit":submit_action,
        "status":"status",
        "result":"result",
        "export":{"action":"result","view":"export"},
        "required_fields":{"status":["job_id"],"result":["job_id","limit"]},
        "result_limit":{"min":1,"max":50},
        "source_reference_from_status":{
            "job_id":"id","result_id":"artifact","required_state":"completed"},
    })
}

fn research_capabilities_section(section: Option<ResearchCapabilitySection>) -> Value {
    use ResearchCapabilitySection as Section;
    let Some(section) = section else {
        // Preserve the established v1 shape for existing consumers. New tools
        // should ask for `overview`, then only the descriptors they use.
        return research_capabilities();
    };
    const SECTIONS: &[Section] = &[
        Section::PinDataset,
        Section::DatedSource,
        Section::NamedHistorical,
        Section::Retention,
        Section::StrategyIds,
        Section::GraphBacktest,
        Section::GraphGrid,
        Section::GraphGridProof,
        Section::GraphGridCostStress,
        Section::GraphGridOosCostStress,
        Section::GraphGridOosTemporalAttribution,
        Section::GraphGridOosMultiPeriodRobustness,
        Section::GraphGridAnchorTransfer,
        Section::CompareResults,
        Section::EventStudy,
        Section::MultivariateStudy,
        Section::HypothesisStudy,
        Section::HypothesisFamily,
        Section::BasketBacktest,
        Section::LinearBacktest,
        Section::MixedBacktest,
        Section::DatedBacktest,
        Section::JointAnalysis,
        Section::JointGraphStudy,
        Section::JointGatePortfolioBacktest,
        Section::PortfolioBacktest,
        Section::PortfolioAnchorTransfer,
        Section::PairResidualStudy,
        Section::StrategyCompositions,
        Section::StrategyDefinitions,
        Section::SupportedDataModes,
        Section::UnavailableDataModes,
        Section::TimeframesMs,
        Section::Limits,
        Section::ResourceProof,
        Section::IpcIsolation,
        Section::ResultViews,
        Section::Decisions,
        Section::Oos,
        Section::Economics,
        Section::SourceEvidence,
    ];
    if section == Section::Overview {
        return json!({
            "schema":"okx.research.capabilities.overview/v1",
            "manifest_schema":"okx.research.capabilities/v1",
            "quality":"fresh",
            "sections":SECTIONS,
            "section_count":SECTIONS.len(),
            "detail_request":{"action":"capabilities","section":"<section-name>"},
            "legacy_full_request":{"action":"capabilities"},
            "trading_authority":false,
        });
    }
    let name = serde_json::to_value(section).expect("capability section serializes");
    let key = name
        .as_str()
        .expect("capability section is a snake_case name");
    let descriptor = if section == Section::NamedHistorical {
        json!({
            "version":"okx.research.named-historical/v1",
            "actions":[
                {"action":"named_graph_backtest","recipe":"pinned_named_graph_backtest","max_bars":10000,
                 "result_views":["summary","trades","equity","export"]},
                {"action":"named_graph_grid","recipe":"pinned_named_graph_grid","max_bars":10000,
                 "max_variants":100,"overrides":"authored_top_level_scalar_only",
                 "selection":"train_only","result_views":["summary","variants","export"]},
                {"action":"named_portfolio_backtest","recipe":"pinned_named_portfolio","max_bars_each":8192,
                 "sources":"two_exact_grid_spot_same_quote","ledger":"shared_decimal_next_open",
                 "result_views":["summary","trades","equity","export"]}
            ],
            "request_fields":["idempotency_key","recipe"],
            "definition_snapshot":"immutable_sha256_exact_revisions",
            "source":"sha256_pinned_spot",
            "dataset_reference":{
                "capture_action":"pin_dataset",
                "read_request":{"action":"result","view":"summary","limit":1},
                "read_job_id_from":"status.data.id",
                "dataset_manifest_from":"result.data.dataset_artifact",
                "job_result_wrapper_from":"status.data.artifact",
                "wrapper_is_dataset_manifest":false,
                "recipe_fields":{"named_graph_backtest":"recipe.dataset_artifact_id",
                    "named_graph_grid":"recipe.template.dataset_artifact_id",
                    "named_portfolio_backtest":["recipe.primary.artifact_id","recipe.secondary.artifact_id"]}
            },
            "data_mode":"counterfactual",
            "historical_publication_verified":false,
            "result_proof":"authored_recipe_and_existing_semantic_export",
            "status":"status","cancel":"cancel","result":"result",
            "trading_authority":false,
        })
    } else if section == Section::MultivariateStudy {
        multivariate::capabilities()
    } else if section == Section::BasketBacktest {
        basket_backtest::capabilities()
    } else if section == Section::DatedBacktest {
        dated_backtest::capabilities()
    } else if section == Section::MixedBacktest {
        linear_backtest::mixed_capabilities()
    } else if section == Section::LinearBacktest {
        linear_backtest::capabilities()
    } else if section == Section::HypothesisFamily {
        hypothesis::family_capabilities()
    } else if section == Section::HypothesisStudy {
        hypothesis::capabilities()
    } else if section == Section::JointGatePortfolioBacktest {
        // Discovery is opt-in: the legacy no-section manifest is already
        // close to Edge's size envelope and MUST stay byte-for-byte stable.
        json!({
            "action":"joint_gate_portfolio_backtest",
            "version":okx_research_protocol::analytics::JOINT_GATE_PORTFOLIO_BACKTEST_VERSION,
            "schema":portfolio_joint_gate::ROOT_SCHEMA,
            "input":"two_sha_pinned_same_grid_spot_native_graph_sources",
            "gates":["and","or"],
            "signal":"strict_null_combined_boolean_or_event",
            "targets":"one_true_or_false_pair_weight_bps_0_to_10000_total_each",
            "missing_policy":"unknown_holds_existing_positions",
            "pre_warmup":"no_trade",
            "execution":"existing_shared_quote_cash_next_open_decimal_ledger",
            "max_source_bars_each":8192,
            "max_aggregate_graph_cells":8000000,
            "train_oos":"frozen_graph_70_30_separate_ledger",
            "baselines":["all_cash","equal_weight_50_50_buy_and_hold"],
            "available_result_views":["summary","trades","equity","export"],
            "semantic_export":"full_reexecution_two_money_windows",
            "historical_publication_verified":false,
            "trading_authority":false,
        })
    } else if section == Section::GraphGridProof {
        json!({
            "action":"graph_grid_proof",
            "version":graph_grid_proof::ROOT_SCHEMA,
            "source":{"kind":"graph_grid","schema":GraphGridSchema::V2},
            "reference_fields":["job_id","result_id"],
            "verification":"full_original_roster_train_selection_and_all_replay_leaves",
            "resource_owner":"existing_research_heavy_gate",
            "available_result_views":["summary","export"],
            "lifecycle":research_job_lifecycle("graph_grid_proof"),
            "historical_publication_verified":false,
            "statistical_significance_verified":false,
            "trading_authority":false
        })
    } else if section == Section::GraphGridCostStress {
        json!({
            "action":"graph_grid_cost_stress",
            "version":graph_grid_cost_stress::ROOT_SCHEMA,
            "source":{"kind":"graph_grid","schema":GraphGridSchema::V2},
            "reference_fields":["job_id","result_id"],
            "scenarios":{"min":1,"max":4,
                "fields":["id","taker_fee_delta_bps","slippage_delta_bps"],
                "adverse_delta_bps":{"min":0,"max":1000}},
            "train_selection":"frozen_no_reselection",
            "available_result_views":["summary","variants","export"],
            "lifecycle":research_job_lifecycle("graph_grid_cost_stress"),
            "historical_publication_verified":false,
            "statistical_significance_verified":false,
            "trading_authority":false,
        })
    } else if section == Section::GraphGridOosCostStress {
        json!({
            "action":"graph_grid_oos_cost_stress",
            "version":graph_grid_oos_cost_stress::ROOT_SCHEMA,
            "source":{"kind":"graph_grid_cost_stress",
                "schema":graph_grid_cost_stress::ROOT_SCHEMA},
            "reference_fields":["job_id","result_id"],
            "replay":"frozen_train_winner_all_original_scenarios_no_oos_tuning",
            "available_result_views":["summary","variants","export"],
            "lifecycle":research_job_lifecycle("graph_grid_oos_cost_stress"),
            "historical_publication_verified":false,
            "statistical_significance_verified":false,
            "trading_authority":false,
        })
    } else if section == Section::GraphGridOosTemporalAttribution {
        json!({
            "action":"graph_grid_oos_temporal_attribution",
            "version":graph_grid_oos_temporal_attribution::ROOT_SCHEMA,
            "source":{"kind":"graph_grid_oos_cost_stress",
                "schema":graph_grid_oos_cost_stress::ROOT_SCHEMA},
            "reference_fields":["job_id","result_id"],
            "holdout_windows":3,
            "window_policy":"native_fixed_chronological_no_repartition_or_tuning",
            "available_result_views":["summary","variants","export"],
            "lifecycle":research_job_lifecycle("graph_grid_oos_temporal_attribution"),
            "historical_publication_verified":false,
            "statistical_significance_verified":false,
            "trading_authority":false,
        })
    } else if section == Section::GraphGridOosMultiPeriodRobustness {
        json!({
            "action":"graph_grid_oos_multi_period_robustness",
            "version":graph_grid_oos_multi_period_robustness::ROOT_SCHEMA,
            "sources":{"kind":"graph_grid_oos_temporal_attribution",
                "schema":graph_grid_oos_temporal_attribution::ROOT_SCHEMA,
                "min":2,"max":8,"nonoverlapping_periods":true},
            "reference_fields":["job_id","result_id"],
            "comparison":"descriptive_no_period_weights_or_winner_selection",
            "minimum_holdout_bars":okx_research::graph_grid_oos_multi_period::MIN_HOLDOUT_BARS,
            "equal_holdout_bar_count_required":true,
            "same_selected_graph_and_variant_required":true,
            "available_result_views":["summary","variants","export"],
            "lifecycle":research_job_lifecycle("graph_grid_oos_multi_period_robustness"),
            "historical_publication_verified":false,
            "statistical_significance_verified":false,
            "trading_authority":false,
        })
    } else if section == Section::GraphGridAnchorTransfer {
        json!({
            "action":"graph_grid_anchor_transfer",
            "version":graph_grid_anchor_transfer::ROOT_SCHEMA,
            "anchor":{"kind":"graph_grid","schema":graph_grid_anchor_transfer::SOURCE_SCHEMA},
            "targets":{"kind":"graph_grid","schema":graph_grid_anchor_transfer::SOURCE_SCHEMA,
                "min":1,"max":8},
            "reference_fields":["job_id","result_id"],
            "transfer":"frozen_anchor_train_selection_no_target_reselection",
            "minimum_holdout_bars":okx_research::graph_grid_anchor_transfer::MIN_HOLDOUT_BARS,
            "equal_holdout_bar_count_required":true,
            "target_dataset_must_follow_anchor":true,
            "available_result_views":["summary","variants","export"],
            "lifecycle":research_job_lifecycle("graph_grid_anchor_transfer"),
            "historical_publication_verified":false,
            "statistical_significance_verified":false,
            "trading_authority":false,
        })
    } else if section == Section::DatedSource {
        dated_sources::capabilities()
    } else if section == Section::PinDataset {
        json!({
            "action":"pin_dataset",
            "artifact_schema":pinned_dataset::DATASET_SCHEMA,
            "source":{"venue":"okx","kind":pinned_dataset::SOURCE_KIND,
                "version":pinned_dataset::SOURCE_VERSION,
                "availability":pinned_dataset::SOURCE_AVAILABILITY},
            "products":["spot","linear_swap"],
            "linear_swap_reference":"verified_current_capture_not_historical",
            "linear_swap_volume_unit":"contracts",
            "funding_projection":false,
            "closed_candles_only":true,
            "max_bars":8192,
            "max_artifact_page_bars":4096,
            "result_identity":{
                "status_artifact":"job_result_wrapper",
                "dataset_manifest":"result.data.dataset_artifact",
                "read_request":{"action":"result","view":"summary","limit":1},
                "wrapper_is_dataset_manifest":false
            },
            "historical_publication_verified":false,
            "trading_authority":false,
        })
    } else if section == Section::Retention {
        json!({
            "action":"retention",
            "version":"okx.research.retention/v1",
            "operations":["inspect","pin","unpin","collect"],
            "dry_run_default":true,
            "collect_limit":{"min":1,"max":128},
            "retention_days":7,
            "pin_quota":jobs::MAX_PINNED_JOBS,
            "pin_target":"terminal_nonexpired_completed_jobs_only",
            "decision_pin":"protected_from_external_unpin",
            "graph_limits":{"max_depth":96,"max_nodes":65536,"max_catalog_roots":8192},
            "concurrency":"exclusive_catalog_admission_and_commit_fence",
            "orphan_reclamation":"startup_only_bounded_evidence_sha",
            "startup_orphan_sweep":{
                "receipt_schema":"okx.research.startup-orphan-sweep/v1",
                "readback":"retention.collect.storage.orphan_sweep",
                "status_values":["COMPLETED","DEFERRED"],
                "scope":"research_evidence_json_only"
            },
            "sha_payload_storage":{"max_bytes":okx_research::DEFAULT_RESEARCH_STORAGE_BYTE_LIMIT,
                "scope":"evidence_and_source_cache_regular_file_lengths_only",
                "quota_behavior":"refuse_new_bytes_preserve_existing_sha",
                "usage":"retention.collect.storage"},
            "storage":"research_sqlite_and_sha_evidence_only",
            "trading_authority":false,
        })
    } else {
        research_capabilities()
            .get(key)
            .cloned()
            .expect("all advertised sections exist in the legacy manifest")
    };
    json!({
        "schema":"okx.research.capability-section/v1",
        "section":key,
        "descriptor":descriptor,
        "quality":"fresh",
        "trading_authority":false,
    })
}
#[cfg(test)]
#[path = "tests/research_capabilities_contract.rs"]
mod research_capabilities_contract;

#[cfg(test)]
#[path = "tests/pin_dataset_abuse.rs"]
mod pin_dataset_abuse_tests;

#[cfg(test)]
mod compact_batch_summary_tests {
    use super::*;

    #[test]
    fn batch_summary_excludes_bulky_per_instrument_grid_and_preserves_cursor() {
        let (root, service) = super::artifact_job_fixtures::service();
        let mut row = artifact_job_fixtures::audited_batch_row(0, "USDT", "0", "0", "0", "0", "0");
        if let BatchInstrument::Completed(completed) = &mut row {
            let selected = okx_analysis::operators::StrategyParameters::Ema(
                okx_analysis::operators::EmaParameters { fast: 1, slow: 4 },
            );
            completed.grid = Some(contracts::NamedGridEvidence {
                selected,
                split_index: 300,
                train_dataset_hash: "fixture-train".into(),
                train_range: contracts::EvidenceRange {
                    start_ms: 0,
                    end_ms: 18_000_000,
                },
                warmup_bars: 100,
                seed: 7,
                strategy_id: "ema_cross_v1".into(),
                test_range: contracts::EvidenceRange {
                    start_ms: 18_000_000,
                    end_ms: 24_000_000,
                },
                train: completed.summary.clone(),
                variants: (2..=100)
                    .map(|slow| replay::GridCandidate {
                        parameters: okx_analysis::operators::StrategyParameters::Ema(
                            okx_analysis::operators::EmaParameters { fast: 1, slow },
                        ),
                        train: completed.summary.clone(),
                        train_result_hash: format!("fixture-train-{slow}"),
                        test: None,
                        test_fees_x2: None,
                    })
                    .collect(),
                selection_warning: "fixture".into(),
            });
        }
        assert!(serde_json::to_vec(&row).unwrap().len() > 12_000);
        let (_, result_id) = BatchManifest::publish(&service.artifacts, None, vec![row]).unwrap();
        let (job, new, _) = service
            .jobs
            .enqueue("k9-batch-summary-fixture".into(), "b".repeat(64))
            .unwrap();
        assert!(new);
        service
            .jobs
            .update(&job.id, jobs::State::Completed, Some(result_id), None)
            .unwrap();
        let summary = service
            .result_page(job.id, None, 1, ResearchResultView::Summary)
            .unwrap();
        assert_eq!(summary["view"], "summary");
        assert_eq!(summary["rows"][0]["state"], "completed");
        assert_eq!(summary["rows"][0]["trades_cursor"], "instrument:0:0");
        assert_eq!(summary["returned_rows"], 1);
        assert!(!summary.to_string().contains("train_result_hash"));
        assert!(!summary.to_string().contains("variants"));
        assert!(summary.to_string().len() < 6500);
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}
