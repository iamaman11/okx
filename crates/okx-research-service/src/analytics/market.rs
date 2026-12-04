use super::*;
use crate::public_catalog::UniversePage;
use okx_analysis::operators::{Operator, registry, scalar};
use replay::Bar;
use serde::{Deserialize, Serialize, de::DeserializeOwned, ser::SerializeSeq};
use sha2::Digest;
use std::{cell::Cell, collections::BTreeMap, io::Write, marker::PhantomData};
use tracing::Instrument;
#[derive(Clone)]
struct Loaded {
    instrument: String,
    bars: Result<Arc<Vec<Bar>>, String>,
    ticker: Option<Result<okx_research_protocol::research_ipc::ResearchTicker, String>>,
    funding: Option<Result<Vec<(u64, f64)>, String>>,
    // Keep OI event timestamps; endpoint values alone cannot prove coverage.
    oi: Option<Result<Vec<(u64, f64)>, String>>,
    excluded: Option<usize>,
}

#[path = "market_contracts.rs"]
mod contracts;
use contracts::*;
pub(super) use contracts::{MarketCompleted, MarketPages, MarketRow};

#[path = "market_replay_proof.rs"]
mod replay_proof;
#[cfg(test)]
#[path = "tests/market_source_evidence_tests.rs"]
mod source_evidence_tests;

/// A public rate defer is transient source capacity, not durable analytical evidence.
fn market_source_rate_deferred(loaded: &[Loaded]) -> bool {
    let deferred =
        |error: Option<&String>| jobs::is_transient_rate_defer(error.map(String::as_str));
    loaded.iter().any(|row| {
        deferred(row.bars.as_ref().err())
            || deferred(row.ticker.as_ref().and_then(|value| value.as_ref().err()))
            || deferred(row.funding.as_ref().and_then(|value| value.as_ref().err()))
            || deferred(row.oi.as_ref().and_then(|value| value.as_ref().err()))
    })
}

// Each changed result contract needs a new job namespace. This revision
// binds new Market jobs to native result DTOs, not the previous JSON root.
// Archived artifacts remain immutable; reading them requires validation.
fn market_job_schema(fields: &[String]) -> &'static str {
    let funding = fields.iter().any(|field| field == "funding_sum");
    let correlation = fields.iter().any(|field| field == "pearson_correlation");
    if funding && correlation {
        "market/733.typed-result-funding-correlation-v2"
    } else if correlation {
        "market/733.typed-result-correlation-v2"
    } else if funding {
        "market/733.typed-result-funding-v2"
    } else {
        "market/733.typed-result-flat-v2"
    }
}

// Composition retains immutable normalized observations and per-source storage
// proof. It has a distinct namespace from legacy and current flat queries.
fn market_request_schema(
    fields: &[String],
    has_composition: bool,
    oi_composition: bool,
    funding_composition: bool,
) -> &'static str {
    if has_composition || oi_composition || funding_composition {
        "market/733.typed-result-composition-v3"
    } else {
        market_job_schema(fields)
    }
}

fn market_request_fingerprint(
    request: &MarketRequest,
    page: &Option<UniversePage>,
) -> Result<String, String> {
    okx_research::canonical_sha256(&("market/448.cursor-v1", request, page))
        .map_err(|e| e.to_string())
}

fn recorded_universe_input(
    result: &MarketCompleted,
    request: &MarketRequest,
) -> Result<Option<UniversePage>, String> {
    let mut page = result
        .universe_page
        .clone()
        .ok_or("MARKET_CURSOR_REQUEST_MISMATCH")?;
    page.validate()?;
    if page.global_ranking {
        // Restore the catalog receipt used by the original request identity.
        page.has_more = page.universe_size > usize::from(request.limit);
        page.page_count = page.universe_size.min(usize::from(request.limit));
    }
    Ok(Some(page))
}

fn remove_universe_receipt_time(page: &mut Option<UniversePage>) {
    if let Some(page) = page {
        page.remove_receipt_time();
    }
}

pub(super) fn read_market_pages(
    store: &ResearchArtifactStore,
    id: &str,
) -> Result<MarketPages, String> {
    let address = ArtifactId::try_from(id).map_err(|_| "MARKET_ARTIFACT_INVALID")?;
    let manifest: MarketPages = result::read_bounded_evidence(store, &address)?;
    manifest.validate()?;
    Ok(manifest)
}

fn read_completed_market(
    store: &ResearchArtifactStore,
    id: &str,
) -> Result<MarketCompleted, String> {
    let address = ArtifactId::try_from(id).map_err(|_| "INVALID_MARKET_RESULT")?;
    let result: MarketCompleted = result::read_bounded_evidence(store, &address)?;
    result.validate()?;
    Ok(result)
}

pub(super) fn continue_market_page(
    store: &ResearchArtifactStore,
    mut root: MarketCompleted,
    cursor: &str,
) -> Result<MarketCompleted, String> {
    root.validate()?;
    let offset = cursor.parse::<usize>().map_err(|_| "INVALID_CURSOR")?;
    if offset == 0 || offset >= root.total_rows {
        return Err(if root
            .universe_page
            .as_ref()
            .is_some_and(|page| page.global_ranking)
        {
            "GLOBAL_RANK_CURSOR_OUT_OF_RANGE"
        } else {
            "MARKET_CURSOR_OUT_OF_RANGE"
        }
        .into());
    }
    let manifest = read_market_pages(store, root.result_artifact.as_str())?;
    if manifest.total_rows != root.total_rows || manifest.sources != root.sources {
        return Err("MARKET_ARTIFACT_INVALID".into());
    }
    let mut rows: Vec<MarketRow> = result::read_page_window(
        store,
        &manifest.row_pages,
        root.total_rows,
        50,
        offset,
        root.page_limit as u16,
        true,
    )?;
    for row in &rows {
        manifest.validate_row(row)?;
    }
    while rows.len() > 1 && serde_json::to_vec(&rows).map_err(|e| e.to_string())?.len() > 6500 {
        rows.pop();
    }
    if rows.is_empty() {
        return Err("MARKET_ARTIFACT_INVALID".into());
    }
    root.update_page(offset, rows);
    root.validate()?;
    Ok(root)
}

impl AnalyticsService {
    pub async fn market(
        &self,
        request: MarketRequest,
        universe_page: Option<Value>,
        resolved_instruments: Option<Vec<String>>,
    ) -> Result<Value, String> {
        // The IPC envelope owns the wire Value. Decode exactly once before
        // entering the Research business path.
        let universe_page: Option<UniversePage> = universe_page
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "INVALID_MARKET_UNIVERSE_PAGE")?;
        if let Some(page) = &universe_page {
            page.validate()?;
        }
        self.run_market(request, universe_page, resolved_instruments, None)
            .await
    }

    pub(crate) async fn market_standalone(
        &self,
        request: MarketRequest,
        source: &crate::independent_source::IndependentOkxPublicSource,
    ) -> Result<Value, String> {
        self.run_market(request, None, None, Some(source)).await
    }

    async fn run_market(
        &self,
        request: MarketRequest,
        mut universe_page: Option<UniversePage>,
        mut resolved_instruments: Option<Vec<String>>,
        standalone_source: Option<&crate::independent_source::IndependentOkxPublicSource>,
    ) -> Result<Value, String> {
        if !request.valid() {
            return Err("INVALID_MARKET_REQUEST".into());
        }
        // K7 source, type and range validation precedes every venue read.
        let query_plan = planner::AnalysisPlan::compile_market(&request)?;
        let oi_composition = query_plan.composition.as_ref().is_some_and(|plan| {
            plan.sources()
                .contains(&okx_analysis::query_plan::Source::OpenInterest)
        });
        let funding_composition = query_plan.composition.as_ref().is_some_and(|plan| {
            plan.sources()
                .contains(&okx_analysis::query_plan::Source::Funding)
        });
        let window = query_plan.range;
        let closed_end = jiff::Timestamp::now().as_millisecond().max(0) as u64
            / request.timeframe_ms
            * request.timeframe_ms;
        if window.end_ms > closed_end {
            return Err("RANGE_NOT_CLOSED".into());
        }
        let mut hash_request = request.clone();
        let cursor = hash_request.cursor.take();
        let standalone_universe = standalone_source.is_some() && request.universe.is_some();
        if let Some(cursor) = cursor.as_deref() {
            // Reuse the original completed immutable artifact even if the
            // live source bucket has advanced since the preceding page.
            let (job_id, offset) = cursor.split_once(':').ok_or("MARKET_CURSOR_INVALID")?;
            if job_id.len() != 64 || !job_id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("MARKET_CURSOR_INVALID".into());
            }
            let job = self
                .jobs
                .get_async(job_id.into())
                .await
                .map_err(|_| "MARKET_CURSOR_NOT_FOUND")?;
            if job.state != jobs::State::Completed {
                return Err("MARKET_CURSOR_NOT_READY".into());
            }
            let artifact = job.artifact.ok_or("MARKET_CURSOR_NOT_READY")?;
            let store = self.artifacts.clone();
            let offset = offset.to_owned();
            let job_id = job_id.to_owned();
            return self
                .cpu
                .run(Default::default(), move |_| {
                    let value = read_completed_market(&store, &artifact)?;
                    let mut page = if standalone_universe {
                        recorded_universe_input(&value, &hash_request)?
                    } else {
                        universe_page
                    };
                    let expected = value.market_request_fingerprint.as_str();
                    let mut matches = expected == market_request_fingerprint(&hash_request, &page)?;
                    if standalone_universe && !matches {
                        // Standalone scans use reference generation as content identity.
                        // Older artifacts also used the original receipt timestamp.
                        remove_universe_receipt_time(&mut page);
                        matches = expected == market_request_fingerprint(&hash_request, &page)?;
                    }
                    if !matches || value.job_id != job_id {
                        return Err("MARKET_CURSOR_REQUEST_MISMATCH".into());
                    }
                    // A queued request may finish after its live-source time
                    // bucket expires. Let the caller resume page zero of that
                    // exact completed job, without admitting another job or
                    // fetching the same venue sources a second time.
                    let page = if offset == "0" {
                        value
                    } else {
                        continue_market_page(&store, value, &offset)?
                    };
                    serde_json::to_value(page).map_err(|e| e.to_string())
                })
                .await;
        }
        if let Some(source) = standalone_source
            && request.universe.is_some()
        {
            let (page, instruments) =
                crate::public_catalog::resolve_universe(source, &request).await?;
            universe_page = Some(page);
            resolved_instruments = Some(instruments);
        }
        let global_rank = request.universe.as_ref().is_some_and(|u| u.rank_globally);
        if global_rank && resolved_instruments.is_none() {
            return Err("GLOBAL_RANK_UNIVERSE_REQUIRED".into());
        }
        let mut compute_request = request.clone();
        if let Some(names) = resolved_instruments {
            compute_request.instruments = names;
            compute_request.universe = None;
        }
        // Product and quote-currency identity are checked by the same
        // QueryPlan source-port binder as the native composition compiler.
        // Explicit instruments were already checked before source I/O;
        // resolved universes are checked below before durable admission.
        let mut identity_page = universe_page.clone();
        if standalone_universe {
            remove_universe_receipt_time(&mut identity_page);
        }
        let rank_fingerprint = if global_rank {
            Some(
                okx_research::canonical_sha256(&(
                    "market/398.global-v1",
                    &hash_request,
                    &identity_page,
                ))
                .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        let request_fingerprint = market_request_fingerprint(&hash_request, &identity_page)?;
        let bucket = if request
            .fields
            .iter()
            .any(|f| matches!(f.as_str(), "spread_bps" | "oi_change"))
            || oi_composition
        {
            jiff::Timestamp::now().as_millisecond() / 1000
        } else if request.end_ms > jiff::Timestamp::now().as_millisecond().max(0) as u64 {
            jiff::Timestamp::now().as_millisecond() / request.timeframe_ms as i64
        } else {
            0
        };
        let hash = okx_research::canonical_sha256(&(
            market_request_schema(
                &hash_request.fields,
                hash_request.composition.is_some(),
                oi_composition,
                funding_composition,
            ),
            &hash_request,
            &identity_page,
            bucket,
        ))
        .map_err(|e| e.to_string())?;
        let hash = hash.strip_prefix("sha256:").unwrap_or(&hash).to_owned();
        // A cursor reads its immutable original result. Only a new job needs
        // to bind the resolved venue instruments before durable admission.
        // The checked operation IDs/parameters remain those of the first plan.
        let execution_plan = query_plan
            .clone()
            .with_resolved_universe(compute_request.instruments.clone(), global_rank)?;
        // A composed response may also project legacy scalar fields. Bind
        // their *physical* capture sources before job admission as well;
        // the composition compiler already binds its reachable graph ports.
        // Neither path may discover an unsupported instrument after source I/O.
        if execution_plan.composition.is_some() {
            use okx_analysis::query_plan::Source;
            for instrument in &execution_plan.universe {
                for kind in [Source::Candles, Source::OpenInterest, Source::Funding] {
                    if execution_plan.sources.contains(&kind) {
                        capture_source_ports(&execution_plan, instrument, kind)?;
                    }
                }
            }
        }
        let (job, new, cancel) = self
            .jobs
            .enqueue_async(
                okx_research_protocol::research_ipc::IdempotencyKey::new(format!("market-{hash}"))
                    .map_err(str::to_owned)?,
                hash.clone(),
            )
            .await?;
        tracing::info!(job_id = %job.id, stage = "admission", state = if new { "queued" } else { "replayed" }, "market job admission");
        if !new {
            // A retained partial artifact is NOT a completed response. In
            // particular a cancelled/interrupted job must never be mistaken
            // for a successful cached market query after reconnect.
            if let Some(artifact) = job
                .artifact
                .as_ref()
                .filter(|_| job.state == jobs::State::Completed)
                .cloned()
            {
                let store = self.artifacts.clone();
                return self
                    .cpu
                    .run(Default::default(), move |_| {
                        let completed = read_completed_market(&store, &artifact)?;
                        serde_json::to_value(completed).map_err(|e| e.to_string())
                    })
                    .await;
            }
            return with_universe_page(json!(job), universe_page.as_ref());
        }
        let queued_page = universe_page.clone();
        let context = MarketContext {
            job_id: hash.clone(),
            query_plan,
            rank_request_fingerprint: rank_fingerprint
                .as_deref()
                .map(ArtifactId::try_from)
                .transpose()
                .map_err(|e| e.to_string())?,
            market_request_fingerprint: ArtifactId::try_from(request_fingerprint.as_str())
                .map_err(|e| e.to_string())?,
            universe_page,
        };
        let this = self.clone();
        let mut task = tokio::spawn(async move {
            this.jobs
                .update_async(hash.clone(), jobs::State::Running, None, None)
                .await?;
            tracing::info!(job_id = %hash, stage = "execution", state = "running", "market job running");
            // Two global scans at most, using the existing analytics semaphore.
            let _permit = if global_rank {
                Some(
                    this.heavy
                        .acquire()
                        .await
                        .map_err(|_| "ANALYTICS_QUEUE_CLOSED")?,
                )
            } else {
                None
            };
            let outcome = this
                .market_execute(compute_request, cancel.clone(), global_rank, execution_plan, context)
                .await;
            match &outcome {
                Ok(value) => {
                    let store = this.artifacts.clone();
                    let value = value.clone();
                    let artifact = this
                        .cpu
                        .run(cancel.clone(), move |_| {
                            Ok(store.publish_evidence(&value).map_err(|e| e.to_string())?.0)
                        })
                        .await?;
                    let committed = this.jobs
                        .update_async(hash.clone(), jobs::State::Completed, Some(artifact), None)
                        .await?;
                    if !committed {
                        tracing::info!(job_id = %hash, stage = "terminal", state = "cancelled", "market completion lost cancellation race");
                        return Err("CANCELLED".into());
                    }
                    tracing::info!(job_id = %hash, stage = "terminal", state = "completed", "market job completed");
                }
                Err(e) => {
                    let reason_code = jobs::job_diagnostics::safe_reason(e);
                    let state = if cancel.load(Ordering::Acquire) { "cancelled" } else { "failed" };
                    this.jobs
                        .update_async(
                            hash.clone(),
                            if cancel.load(Ordering::Acquire) {
                                jobs::State::Cancelled
                            } else {
                                jobs::State::Failed
                            },
                            None,
                            Some(e.clone()),
                        )
                        .await?;
                    tracing::info!(job_id = %hash, stage = "terminal", state, reason_code, "market job ended");
                }
            }
            outcome.and_then(|value| serde_json::to_value(value).map_err(|e| e.to_string()))
        }.instrument(tracing::Span::current()));
        match tokio::time::timeout(std::time::Duration::from_secs(2), &mut task).await {
            Ok(result) => result.map_err(|e| e.to_string())?,
            Err(_) => with_universe_page(json!(job), queued_page.as_ref()),
        }
    }
    async fn market_execute(
        &self,
        request: MarketRequest,
        cancel: Arc<super::cpu_executor::Cancel>,
        global_rank: bool,
        plan: okx_analysis::query_plan::QueryPlan,
        context: MarketContext,
    ) -> Result<MarketCompleted, String> {
        // The public request was validated before expanding the immutable
        // venue reference generation. No >100 explicit input is accepted.
        if request.instruments.is_empty()
            || request.instruments.len() > if global_rank { 512 } else { 100 }
            || request.limit == 0
            || request.limit > 50
        {
            return Err("MARKET_LIMIT:BOUNDED_INSTRUMENTS_AND_ROWS".into());
        }
        let meter = Arc::new(crate::source_io::SourceIoMeter::default());
        let (rows, correlation_matrix) = crate::source_io::observe(
            meter.clone(),
            self.market_rows(&request, cancel.clone(), global_rank, plan.clone()),
        )
        .await?;
        let source_io = meter.market_snapshot()?;
        let store = self.artifacts.clone();
        let producer = self.producer.clone();
        self.cpu
            .run(cancel, move |cancel| {
                if cancel.load(Ordering::Acquire) {
                    return Err("CANCELLED".into());
                }
                // Only the first page computes; subsequent pages read exact stored
                // pages rather than reading new venue data or accepting bare offsets.
                let offset = 0usize;
                let total = rows.len();
                let mut row_pages = Vec::new();
                for chunk in rows.chunks(50) {
                    let id = store.publish_evidence(&chunk).map_err(|e| e.to_string())?.0;
                    row_pages.push(ArtifactId::try_from(id.as_str()).map_err(|e| e.to_string())?);
                }
                let manifest = MarketPages {
                    kind: MarketPagesKind::MarketPages,
                    producer,
                    row_pages,
                    total_rows: total,
                    sources: plan.sources.clone(),
                    correlation_matrix: correlation_matrix.clone(),
                    source_io: source_io.clone(),
                };
                manifest.validate()?;
                let result_artifact = store
                    .publish_evidence(&manifest)
                    .map_err(|e| e.to_string())?
                    .0;
                let mut page = rows
                    .into_iter()
                    .skip(offset)
                    .take(request.limit as usize)
                    .collect::<Vec<_>>();
                while page.len() > 1
                    && serde_json::to_vec(&page).map_err(|e| e.to_string())?.len() > 6500
                {
                    page.pop();
                }
                let returned = page.len();
                let mut completed = MarketCompleted {
                    kind: MarketResultKind::Market,
                    result_artifact: ArtifactId::try_from(result_artifact.as_str())
                        .map_err(|e| e.to_string())?,
                    rows: Vec::new(),
                    returned_rows: 0,
                    total_rows: total,
                    next_cursor: None,
                    sources: plan.sources,
                    correlation_matrix,
                    source_io,
                    job_id: context.job_id,
                    page_limit: returned,
                    query_plan: context.query_plan,
                    rank_request_fingerprint: context.rank_request_fingerprint,
                    market_request_fingerprint: context.market_request_fingerprint,
                    universe_page: context.universe_page,
                };
                completed.update_page(offset, page);
                completed.validate()?;
                Ok(completed)
            })
            .await
    }
    pub fn market_capabilities(&self) -> Value {
        let correlation_matrix = json!({"input":"closed_candle_log_returns",
            "minimum_common_pairs":30,
            "join":"exact_event_time_no_forward_fill",
            "availability":"after_candle_close",
            "source_coverage":"correlation_matrix.source_coverage",
            "pair_coverage":"correlation_matrix.pair_diagnostics",
            "pair_layout":"upper_triangle_without_diagonal",
            "pair_reason_codes":["AVAILABLE","INSUFFICIENT_COMMON_PAIRS",
                "ZERO_VARIANCE_OR_NONFINITE_CORRELATION",
                "SOURCE_SERIES_UNAVAILABLE_OR_GAPPED",
                "ALIGNMENT_DUPLICATE_OR_UNORDERED_TIME","ALIGNMENT_INVALID_AVAILABILITY"]});
        let operators = okx_analysis::operators::SUPPORTED_OPERATORS
            .iter()
            .map(|&operator| {
                let info = okx_analysis::operators::registry(operator);
                let typed_inputs = info
                    .inputs
                    .iter()
                    .map(|name| {
                        okx_analysis::query_plan::input(name).expect("registered operator input")
                    })
                    .collect::<Vec<_>>();
                json!({"name":operator,"version":info.version,"status":"code_supported",
                    "route_status":"public_market_screen_compare",
                    "data_availability":info.data_availability,"time_basis":info.time_basis,
                    "output_shape":info.output_shape,"unit":info.output_unit,
                    "effects":info.effects,"inputs":info.inputs,
                    "typed_inputs":typed_inputs})
            })
            .collect::<Vec<_>>();
        // The pure Rust owner publishes this one finite, typed catalog. No
        // manually maintained worker JSON list may drift from the compiler.
        let composition_operations = okx_analysis::query_plan::series_operation_contracts();
        let composition_sources = okx_analysis::query_plan::series_source_contracts();
        let composition_input_sources = composition_sources
            .iter()
            .map(|contract| contract.id.as_str())
            .collect::<Vec<_>>();
        let composition_source_units = composition_sources
            .iter()
            .map(|contract| (contract.id.as_str(), contract.unit))
            .collect::<std::collections::BTreeMap<_, _>>();
        let mut capabilities = json!({"schema":"okx.market.capabilities/v1",
            "route_owner":"okx-research-service","compute_owner":"okx-strategy-core",
            "portfolio_scenario":true,
            "strategy_signal_outbox":true,
            "availability_policy":"actual_data_and_rights_checked_per_request",
            "effects":{"read_sources":true,"write_research_jobs":true,
                "write_finance":false,"write_governance":false,"venue_post":false},
            "actions":["screen","compare","instruments","snapshot","microstructure","capabilities"],
            "timeframes_ms":[60000,180000,300000,900000,1800000,3600000,14400000,86400000],
            "operators":operators,
            "composition":{"version":okx_analysis::query_plan::COMPOSITION_VERSION,
                "available_for":"screen","input_sources":composition_input_sources,
                "source_units":composition_source_units,"source_contracts":composition_sources,
                "ohlc_policy":"same_instrument_closed_candle_grid_no_forward_fill",
                "volume_policy":"venue_native_instrument_volume_spot_base_or_derivative_contracts_no_implicit_conversion",
                "open_interest_policy":"exact_timestamps_no_forward_fill_publication_time_unverified",
                "funding_rate_policy":"sparse_realized_settlement_events_exact_timestamp_no_forward_fill_publication_time_unverified_swap_only",
                "funding_event_alignment":{"location":"funding_event_alignment",
                    "expected_events":null,"join_semantics":"exact_event_timestamp_no_forward_fill",
                    "first_off_grid_ms":"earliest_event_not_on_closed_bar_grid",
                    "first_empty_grid_ms":"not_a_funding_coverage_gap_sparse_events_are_expected",
                    "publication_time_verified":false},
                "source_evidence":{"location":"source_captures.<source>.evidence_artifact",
                    "schema":"okx.market.normalized-source/v2",
                    "chunk_size":4096,"storage":"immutable_content_addressed",
                    "capture_hash":"canonical_source_tuple_sha256",
                    "source_ports":"verified_against_request_bound_rust_contracts",
                    "integrity_location":"source_integrity",
                    "integrity_schema":"okx.market.composition-source-integrity/v1",
                    "metric_reexecution_schema":"okx.market.composition-metric-reexecution/v2",
                    "verification":"bounded_streaming_reconstructed_canonical_capture_hash",
                    "metric_reexecution":"verified_source_rehydration_and_semantic_row_or_explicit_not_verified",
                    "max_metric_reexecution_observations":65536,
                    "retrieval":"retained_with_completed_market_job",
                    "scope":"composition_sources_only",
                    "publication_time_verified_for_oi_and_funding":false},
                "null_diagnostics":{"location":"composition_quality.<result>.issues",
                    "origin_step":true,
                    "origin_event_ms":true,
                    "origin_event_time_is_not_publication_time":true,
                    "reason_codes":["SOURCE_OBSERVATION_MISSING","WARMUP",
                        "DIVISION_BY_ZERO","NON_FINITE_RESULT","NON_POSITIVE_RETURN_INPUT",
                        "EVENT_NOT_TRIGGERED","OUTCOME_UNCONFIRMED","ZERO_VARIANCE"]},
                "source_alignment":{"location":"source_alignment",
                    "when":"composition_depends_on_open_interest",
                    "join_semantics":"exact_closed_bar_timestamp_no_forward_fill",
                    "counts":["expected_observations","observed_candle_observations",
                        "observed_oi_observations","aligned_observations",
                        "paired_return_observations","oi_off_grid_events"],
                    "publication_time_verified":false},
                "operations":composition_operations,
                "limits":{"max_steps":32,"max_depth":8,"max_result_steps":14,"max_cells":8000000,"max_work_units":64000000},
                "result_projection":"last_closed_observation","outcome_policy":"unconfirmed_without_future_bars_never_a_signal"},
            "limits":{"max_explicit_instruments":100,"max_page_rows":50,
                "max_correlation_instruments":8,"max_candles_total":1000000},
            "universe":{"modes":["explicit_instruments","venue_reference_registry"],
                "whole_market_paged":true,"globally_ranked":true,
                "global_rank_requires_explicit_opt_in":true,
                "global_rank_max_instruments":512,
                "global_rank_source_budget_bars":1000000,
                "global_rank_uses_immutable_artifact_cursor":true,
                "max_instruments_per_page":100},
            "quality":"complete"});
        capabilities["correlation_matrix"] = correlation_matrix;
        capabilities
    }
    pub(super) async fn market_rows(
        &self,
        request: &MarketRequest,
        cancel: Arc<super::cpu_executor::Cancel>,
        global_rank: bool,
        plan: okx_analysis::query_plan::QueryPlan,
    ) -> Result<(Vec<MarketRow>, Option<CorrelationMatrix>), String> {
        let need_candles = plan
            .sources
            .contains(&okx_analysis::query_plan::Source::Candles);
        let need_oi = plan
            .sources
            .contains(&okx_analysis::query_plan::Source::OpenInterest);
        let need_funding = plan
            .sources
            .contains(&okx_analysis::query_plan::Source::Funding);
        let count = (request.end_ms - request.start_ms) / request.timeframe_ms;
        let total_bars = count
            .checked_mul(request.instruments.len() as u64)
            .ok_or("LIMIT_TOTAL_BARS:OVERFLOW")?;
        if (need_candles || need_oi || need_funding) && total_bars > 1_000_000 {
            return Err("LIMIT_TOTAL_BARS:1000000".into());
        }
        // The QueryPlan checked the same source and graph-wide work budget
        // against the resolved universe before durable job admission. Do not
        // recompile user step descriptions after planning; this second guard
        // protects direct internal calls to market_rows.
        if let Some(composition) = &plan.composition {
            composition.validate_global_budget(total_bars)?;
        }
        let loading = stream::iter(request.instruments.iter().cloned().map(|instrument| {
            let sources = self.sources.clone();
            let fields = request.fields.clone();
            let (start, end, ms) = (request.start_ms, request.end_ms, request.timeframe_ms);
            async move {
                let bars = if need_candles {
                    sources
                        .candles(&instrument, ms, start, end, global_rank)
                        .await
                } else {
                    Ok(Arc::new(Vec::new()))
                };
                let key = cache::SourceKey {
                    source: "candles".into(),
                    instrument: instrument.clone(),
                    timeframe_ms: ms,
                    start_ms: start,
                    end_ms: end
                        .min(jiff::Timestamp::now().as_millisecond().max(0) as u64 / ms * ms),
                    closed_only: true,
                    schema: 1,
                };
                let excluded = sources.excluded.lock().unwrap().get(&key).copied();
                let ticker = if fields.iter().any(|f| f == "spread_bps") {
                    let _p = sources.cache.permit().await;
                    Some(
                        sources
                            .bootstrap
                            .analytics_ticker(&instrument)
                            .await
                            .map_err(|e| e.to_string()),
                    )
                } else {
                    None
                };
                let funding = if need_funding {
                    Some(sources.funding(&instrument, start, end).await)
                } else {
                    None
                };
                let oi = if need_oi {
                    let _p = sources.cache.permit().await;
                    Some(
                        async {
                            let period = sources::timeframe(ms)?;
                            let raw = sources
                                .bootstrap
                                .analytics_oi(&instrument, period)
                                .await
                                .map_err(|e| e.to_string())?;
                            let mut rows = std::collections::BTreeMap::new();
                            for r in raw {
                                let t = r.ts.parse::<u64>().map_err(|e| e.to_string())?;
                                if t >= start && t < end {
                                    let v = r.oi.parse::<f64>().map_err(|e| e.to_string())?;
                                    if !v.is_finite() {
                                        return Err("NONFINITE_OI".into());
                                    }
                                    if rows.insert(t, v).is_some() {
                                        return Err("OI_DUPLICATE_TIMESTAMP".into());
                                    }
                                }
                            }
                            // Preserve all time keys for the strict per-bar
                            // coverage check in compute_row_checked.
                            Ok(rows.into_iter().collect())
                        }
                        .await,
                    )
                } else {
                    None
                };
                Loaded {
                    instrument,
                    bars,
                    ticker,
                    funding,
                    oi,
                    excluded,
                }
            }
        }))
        .buffered(4)
        .collect::<Vec<_>>();
        let loaded = tokio::select! {data=loading=>data,_=super::cpu_executor::cancelled(cancel.clone())=>return Err("CANCELLED".into())};
        if market_source_rate_deferred(&loaded) {
            // No immutable partial artifact: Jobs::enqueue requeues this same request.
            return Err("OKX rate/backpressure defer: MARKET_SOURCE_RETRYABLE".into());
        }
        if global_rank
            && need_candles
            && loaded.iter().any(|row| {
                !row.bars.as_ref().is_ok_and(|bars| {
                    complete_rank_history(
                        bars,
                        request.start_ms,
                        request.end_ms,
                        request.timeframe_ms,
                    )
                })
            })
        {
            return Err("GLOBAL_RANK_CANDLE_COVERAGE_INCOMPLETE".into());
        }
        let request = request.clone();
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let matrix = if matches!(request.action, MarketAction::Compare)
                    && request
                        .fields
                        .iter()
                        .any(|field| field == "pearson_correlation")
                {
                    if loaded.len() > 8 {
                        return Err("CORRELATION_MATRIX_LIMIT:8".into());
                    }
                    Some(compute_correlation_matrix(
                        &loaded,
                        request.timeframe_ms,
                        request.end_ms,
                    ))
                } else {
                    None
                };
                let peer = loaded
                    .first()
                    .and_then(|row| row.bars.as_ref().ok())
                    .cloned();
                let mut rows = Vec::new();
                // Only surviving result rows own source evidence. Publishing
                // while computing would leak permanent unreferenced blobs for
                // rejected global ranks and ordinary metric filters.
                let mut source_inputs = Vec::new();
                for row in loaded {
                    if cancel.load(Ordering::Acquire) {
                        return Err("CANCELLED".into());
                    }
                    if plan.composition.is_some() {
                        let source_index = source_inputs.len();
                        source_inputs.push(row.clone());
                        let mut result = compute_market_row(
                            row,
                            &request,
                            peer.as_deref(),
                            &plan,
                            need_candles,
                        )?;
                        result.evidence_source_index = Some(source_index);
                        rows.push(result);
                    } else {
                        rows.push(compute_market_row(
                            row,
                            &request,
                            peer.as_deref(),
                            &plan,
                            need_candles,
                        )?);
                    }
                }
                if global_rank {
                    // Never drop deficient candidates via a metric filter and
                    // pretend the surviving rows prove a full-venue ranking.
                    sort_market_rows(&mut rows, request.sort.as_ref(), true)?;
                }
                for filter in &request.filters {
                    rows.retain(|row| {
                        row.metric(&filter.field).is_some_and(|v| {
                            filter.min.is_none_or(|min| v >= min)
                                && filter.max.is_none_or(|max| v <= max)
                        })
                    });
                }
                if !global_rank {
                    sort_market_rows(&mut rows, request.sort.as_ref(), false)?;
                }
                if plan.composition.is_some() {
                    for result in &mut rows {
                        if cancel.load(Ordering::Acquire) {
                            return Err("CANCELLED".into());
                        }
                        let index = result
                            .evidence_source_index
                            .take()
                            .ok_or("COMPOSITION_SOURCE_INDEX_MISSING")?;
                        let inputs = source_inputs
                            .get(index)
                            .ok_or("COMPOSITION_SOURCE_INDEX_INVALID")?;
                        let evidence = publish_composition_source_evidence(
                            &store, inputs, &request, &plan, &cancel,
                        )?;
                        attach_source_evidence(result, evidence)?;
                        let integrity =
                            verify_source_pages(&store, result, &request, &plan, &cancel)?;
                        let proof = replay_proof::verify_metrics(
                            &store,
                            result,
                            &integrity,
                            &request,
                            &plan,
                            need_candles,
                            &cancel,
                        )?;
                        result.source_integrity = Some(integrity.with_reexecution(proof));
                        result.validate_for_sources(&plan.sources)?;
                    }
                }
                Ok((rows, matrix))
            })
            .await
    }
}

// The evidence is the exact normalized input to the checked composition,
// published in bounded pages. The existing source-capture hashes remain the
// domain-separated witnesses over the full ordered source, not over pages.
// Neither a missing source nor a failed source read creates a fabricated page.
const MARKET_SOURCE_EVIDENCE_CHUNK: usize = 4096;
const MARKET_SOURCE_MAX_POINTS: usize = 1_000_000;
const MARKET_SOURCE_MAX_ARTIFACT_BYTES: u64 = 8 * 1024 * 1024;
type PublishedMarketSource = (&'static str, String, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum NormalizedSourceSchema {
    #[serde(rename = "okx.market.normalized-source/v1")]
    V1,
    #[serde(rename = "okx.market.normalized-source/v2")]
    V2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum NormalizedSourceKind {
    Candles,
    OpenInterest,
    FundingRate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NormalizedSourceTime {
    ClosedCandleTime,
    ObservationEventTimePublicationUnverified,
    RealizedSettlementEventTimePublicationUnverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NormalizedSourceAvailability {
    AfterClosedBar,
    HistoricalEventOnly,
}

impl NormalizedSourceKind {
    fn from_name(name: &str) -> Result<Self, String> {
        match name {
            "candles" => Ok(Self::Candles),
            "open_interest" => Ok(Self::OpenInterest),
            "funding_rate" => Ok(Self::FundingRate),
            _ => Err("COMPOSITION_SOURCE_EVIDENCE_MISMATCH".into()),
        }
    }

    fn hash_domain(self) -> &'static str {
        match self {
            Self::Candles => "okx.market.candle-source-capture/v1",
            Self::OpenInterest => "okx.market.oi-source-capture/v1",
            Self::FundingRate => "okx.market.funding-realized-event-source-capture/v1",
        }
    }

    fn time_basis(self) -> NormalizedSourceTime {
        match self {
            Self::Candles => NormalizedSourceTime::ClosedCandleTime,
            Self::OpenInterest => NormalizedSourceTime::ObservationEventTimePublicationUnverified,
            Self::FundingRate => {
                NormalizedSourceTime::RealizedSettlementEventTimePublicationUnverified
            }
        }
    }

    fn availability(self) -> NormalizedSourceAvailability {
        match self {
            Self::Candles => NormalizedSourceAvailability::AfterClosedBar,
            Self::OpenInterest | Self::FundingRate => {
                NormalizedSourceAvailability::HistoricalEventOnly
            }
        }
    }
}

fn present_ports<'de, D, P>(deserializer: D) -> Result<Option<P>, D::Error>
where
    D: serde::Deserializer<'de>,
    P: Deserialize<'de>,
{
    P::deserialize(deserializer).map(Some)
}

/// One source manifest for publication and readback. The compiler-owned
/// BoundSeriesSourcePort is serialize-only. Archived port wire values are
/// compared exactly against its freshly derived representation at this
/// immutable decode boundary, never reconstructed into a duplicate DTO.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "P: Deserialize<'de>"))]
struct NormalizedSourceManifest<P> {
    schema: NormalizedSourceSchema,
    source: NormalizedSourceKind,
    instrument: String,
    requested_start_ms: u64,
    requested_end_ms: u64,
    timeframe_ms: u64,
    capture_hash: ArtifactId,
    hash_domain: String,
    #[serde(
        default,
        deserialize_with = "present_ports",
        skip_serializing_if = "Option::is_none"
    )]
    source_ports: Option<P>,
    observed_points: usize,
    chunk_size: usize,
    chunks: Vec<ArtifactId>,
    time_basis: NormalizedSourceTime,
    publication_time_verified: bool,
    availability_assumption: NormalizedSourceAvailability,
}

impl<P> NormalizedSourceManifest<P> {
    fn validate(&self) -> Result<(), String> {
        if self.instrument.is_empty()
            || self.requested_start_ms >= self.requested_end_ms
            || self.timeframe_ms == 0
            || self.observed_points > MARKET_SOURCE_MAX_POINTS
            || self.chunk_size != MARKET_SOURCE_EVIDENCE_CHUNK
            || self.chunks.len() != self.observed_points.div_ceil(MARKET_SOURCE_EVIDENCE_CHUNK)
            || self.hash_domain != self.source.hash_domain()
            || self.time_basis != self.source.time_basis()
            || self.availability_assumption != self.source.availability()
            || self.publication_time_verified
            || (self.schema == NormalizedSourceSchema::V2) != self.source_ports.is_some()
        {
            return Err("COMPOSITION_SOURCE_EVIDENCE_MISMATCH".into());
        }
        Ok(())
    }
}

type RecordedSourceManifest = NormalizedSourceManifest<Vec<Value>>;

fn read_normalized_source(
    store: &ResearchArtifactStore,
    id: &str,
) -> Result<(RecordedSourceManifest, usize), String> {
    const BAD: &str = "COMPOSITION_SOURCE_EVIDENCE_MISMATCH";
    let id = ArtifactId::try_from(id).map_err(|_| BAD)?;
    let bytes = store
        .read_evidence_bounded(&id, MARKET_SOURCE_MAX_ARTIFACT_BYTES)
        .map_err(|_| BAD)?;
    let manifest: RecordedSourceManifest = serde_json::from_slice(&bytes).map_err(|_| BAD)?;
    manifest.validate()?;
    Ok((manifest, bytes.len()))
}

/// Stream a source's content-addressed pages through the same canonical JSON
/// tuple as the original capture. No 1M-row reconstruction or second
/// full-series buffer is required. This verifies the *recorded* observations,
/// not unavailable venue publication times or a separate execution oracle.
struct VerifiedSourcePages<'a, T> {
    store: &'a ResearchArtifactStore,
    chunks: &'a [ArtifactId],
    expected: usize,
    cancel: &'a super::cpu_executor::Cancel,
    successful_file_reads: &'a Cell<u64>,
    bytes_read: &'a Cell<u64>,
    row: PhantomData<T>,
}

impl<T: Serialize + DeserializeOwned> Serialize for VerifiedSourcePages<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(self.expected))?;
        let mut observed = 0usize;
        for (index, id) in self.chunks.iter().enumerate() {
            if self.cancel.load(Ordering::Acquire) {
                return Err(serde::ser::Error::custom("CANCELLED"));
            }
            let bytes = self
                .store
                .read_evidence_bounded(id, MARKET_SOURCE_MAX_ARTIFACT_BYTES)
                .map_err(serde::ser::Error::custom)?;
            self.successful_file_reads
                .set(self.successful_file_reads.get() + 1);
            self.bytes_read
                .set(self.bytes_read.get() + bytes.len() as u64);
            let rows: Vec<T> = serde_json::from_slice(&bytes).map_err(serde::ser::Error::custom)?;
            if rows.is_empty()
                || rows.len() > MARKET_SOURCE_EVIDENCE_CHUNK
                || (index + 1 < self.chunks.len() && rows.len() != MARKET_SOURCE_EVIDENCE_CHUNK)
            {
                return Err(serde::ser::Error::custom(
                    "COMPOSITION_SOURCE_PAGE_SIZE_INVALID",
                ));
            }
            observed = observed
                .checked_add(rows.len())
                .ok_or_else(|| serde::ser::Error::custom("COMPOSITION_SOURCE_COUNT_OVERFLOW"))?;
            if observed > self.expected {
                return Err(serde::ser::Error::custom(
                    "COMPOSITION_SOURCE_COUNT_MISMATCH",
                ));
            }
            for row in &rows {
                sequence.serialize_element(row)?;
            }
        }
        if observed != self.expected {
            return Err(serde::ser::Error::custom(
                "COMPOSITION_SOURCE_COUNT_MISMATCH",
            ));
        }
        sequence.end()
    }
}

struct SourceHashWriter(sha2::Sha256);

impl Write for SourceHashWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A persisted capture is a physical source group, not a new graph operator.
/// Candles carry all five distinct OHLCV typed ports; OI and funding carry one
/// each. Re-derive them from the checked QueryPlan at write *and* replay time.
fn capture_source_ports(
    plan: &okx_analysis::query_plan::QueryPlan,
    instrument: &str,
    kind: okx_analysis::query_plan::Source,
) -> Result<Vec<okx_analysis::query_plan::BoundSeriesSourcePort>, String> {
    use okx_analysis::query_plan::SERIES_SOURCES;
    let index = plan
        .universe
        .iter()
        .position(|id| id == instrument)
        .ok_or("COMPOSITION_SOURCE_INSTRUMENT_UNBOUND")?;
    // The shared finite catalog owns the source-to-port relationship. Do not
    // hand-maintain a second OHLCV/OI/funding list in the artifact subsystem.
    let sources = SERIES_SOURCES
        .into_iter()
        .filter(|source| source.contract().source == kind)
        .collect::<Vec<_>>();
    if sources.is_empty() {
        return Err("COMPOSITION_SOURCE_PORT_UNSUPPORTED".into());
    }
    sources
        .into_iter()
        .map(|source| source.bind(instrument, plan.range, index))
        .collect()
}

fn verify_one_source_pages<T: Serialize + DeserializeOwned>(
    store: &ResearchArtifactStore,
    request: &MarketRequest,
    instrument: &str,
    capture: &SourceCapture,
    kind: NormalizedSourceKind,
    expected_ports: &[okx_analysis::query_plan::BoundSeriesSourcePort],
    cancel: &super::cpu_executor::Cancel,
) -> Result<VerifiedSource, String> {
    let hash_domain = kind.hash_domain();
    let invalid = || "COMPOSITION_SOURCE_EVIDENCE_MISMATCH".to_owned();
    let manifest_id = capture.artifact().ok_or_else(invalid)?;
    let (manifest, manifest_bytes) = read_normalized_source(store, manifest_id.as_str())?;
    let typed_ports_verified = manifest.schema == NormalizedSourceSchema::V2;
    let ports_match = match &manifest.source_ports {
        Some(ports) => serde_json::to_value(expected_ports)
            .map_err(|_| invalid())?
            .as_array()
            .is_some_and(|expected| expected == ports),
        None => manifest.schema == NormalizedSourceSchema::V1,
    };
    if !ports_match
        || manifest.source != kind
        || manifest.instrument != instrument
        || manifest.requested_start_ms != request.start_ms
        || manifest.requested_end_ms != request.end_ms
        || manifest.timeframe_ms != request.timeframe_ms
        || manifest.hash_domain != hash_domain
        || capture.hash() != &manifest.capture_hash
        || capture.kind() != kind
    {
        return Err(invalid());
    }
    let expected = manifest.observed_points;
    let ids = &manifest.chunks;
    // These counters represent successful artifact fs::read operations during
    // source hash reconstruction, not physical disk reads or all job storage I/O.
    let file_reads = Cell::new(1u64);
    let bytes_read = Cell::new(manifest_bytes as u64);
    let rows = VerifiedSourcePages::<T> {
        store,
        chunks: ids,
        expected,
        cancel,
        successful_file_reads: &file_reads,
        bytes_read: &bytes_read,
        row: PhantomData,
    };
    let mut writer = SourceHashWriter(sha2::Sha256::new());
    serde_json::to_writer(
        &mut writer,
        &(
            hash_domain,
            instrument,
            request.start_ms,
            request.end_ms,
            request.timeframe_ms,
            rows,
        ),
    )
    .map_err(|_| {
        if cancel.load(Ordering::Acquire) {
            "CANCELLED".into()
        } else {
            invalid()
        }
    })?;
    let reconstructed_hash = format!("sha256:{:x}", writer.0.finalize());
    if capture.hash().as_str() != reconstructed_hash || capture.count() != expected {
        return Err(invalid());
    }
    Ok(VerifiedSource {
        source: kind,
        quality: VerifiedCaptureQuality::VerifiedNormalizedCapture,
        pages: ids.len(),
        observed_points: expected,
        capture_hash: manifest.capture_hash,
        source_port_bindings_verified: typed_ports_verified,
        publication_time_verified: false,
        verified_storage_io: StorageIo {
            scope: StorageIoScope::SourceHashReconstructionOnly,
            successful_artifact_file_reads: file_reads.get(),
            artifact_bytes_read: bytes_read.get(),
            os_physical_disk_reads: (),
        },
    })
}

fn verify_source_pages(
    store: &ResearchArtifactStore,
    row: &MarketRow,
    request: &MarketRequest,
    plan: &okx_analysis::query_plan::QueryPlan,
    cancel: &super::cpu_executor::Cancel,
) -> Result<SourceIntegrity, String> {
    use okx_analysis::query_plan::Source;
    plan.composition
        .as_ref()
        .ok_or("COMPOSITION_EVIDENCE_WITHOUT_PLAN")?;
    let mut verified = Vec::new();
    let mut unavailable = Vec::new();
    for (name, kind) in [
        (NormalizedSourceKind::Candles, Source::Candles),
        (NormalizedSourceKind::OpenInterest, Source::OpenInterest),
        (NormalizedSourceKind::FundingRate, Source::Funding),
    ] {
        if !plan.sources.contains(&kind) {
            continue;
        }
        let Some(capture) = row.capture(name) else {
            unavailable.push(name);
            continue;
        };
        let expected_ports = capture_source_ports(plan, &row.instrument, kind)?;
        verified.push(match kind {
            Source::Candles => verify_one_source_pages::<Bar>(
                store,
                request,
                &row.instrument,
                capture,
                name,
                &expected_ports,
                cancel,
            )?,
            _ => verify_one_source_pages::<(u64, f64)>(
                store,
                request,
                &row.instrument,
                capture,
                name,
                &expected_ports,
                cancel,
            )?,
        });
    }
    let typed_ports_verified = verified
        .iter()
        .all(|source| source.source_port_bindings_verified);
    Ok(SourceIntegrity {
        schema: SourceIntegritySchema::V1,
        quality: if !unavailable.is_empty() {
            SourceIntegrityQuality::PartialSourceUnavailable
        } else if !typed_ports_verified {
            SourceIntegrityQuality::PartialLegacySourceBindings
        } else {
            SourceIntegrityQuality::VerifiedNormalizedSources
        },
        verified_sources: verified,
        unavailable_sources: unavailable,
        source_port_bindings_verified: typed_ports_verified,
        replay_metric_reexecution_verified: false,
        historical_publication_time_verified: false,
        proof: SourceProofKind::BoundedChunkReadIdentityAndReconstructedCanonicalCaptureHash,
        metric_reexecution: None,
    })
}

fn attach_source_evidence(
    row: &mut MarketRow,
    evidence: Vec<PublishedMarketSource>,
) -> Result<(), String> {
    for (source, capture_hash, artifact) in evidence {
        let kind = NormalizedSourceKind::from_name(source)?;
        let capture = row
            .source_captures
            .as_mut()
            .and_then(|captures| captures.get_mut(&kind))
            .and_then(Option::as_mut)
            .ok_or("COMPOSITION_SOURCE_CAPTURE_MISSING")?;
        if capture.hash().as_str() != capture_hash || capture.kind() != kind {
            return Err("COMPOSITION_SOURCE_CAPTURE_HASH_MISMATCH".into());
        }
        capture.set_artifact(Some(
            ArtifactId::try_from(artifact.as_str()).map_err(|e| e.to_string())?,
        ));
    }
    Ok(())
}

// Wire-level adversarial tests deliberately construct malformed JSON; decode it
// before invoking the same native verifier. No production JSON adapter.
#[cfg(test)]
fn verify_composition_source_pages(
    store: &ResearchArtifactStore,
    row: &Value,
    request: &MarketRequest,
    plan: &okx_analysis::query_plan::QueryPlan,
    cancel: &super::cpu_executor::Cancel,
) -> Result<Value, String> {
    let row: MarketRow =
        serde_json::from_value(row.clone()).map_err(|_| "COMPOSITION_SOURCE_EVIDENCE_MISMATCH")?;
    serde_json::to_value(verify_source_pages(store, &row, request, plan, cancel)?)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
fn attach_composition_source_evidence(
    result: Value,
    evidence: Vec<PublishedMarketSource>,
) -> Result<Value, String> {
    let mut row: MarketRow =
        serde_json::from_value(result).map_err(|_| "COMPOSITION_SOURCE_CAPTURE_HASH_MISMATCH")?;
    attach_source_evidence(&mut row, evidence)?;
    serde_json::to_value(row).map_err(|e| e.to_string())
}

fn capture_hash<T: Serialize + ?Sized>(
    kind: NormalizedSourceKind,
    instrument: &str,
    request: &MarketRequest,
    observations: &T,
) -> Result<ArtifactId, String> {
    let hash = okx_research::canonical_sha256(&(
        kind.hash_domain(),
        instrument,
        request.start_ms,
        request.end_ms,
        request.timeframe_ms,
        observations,
    ))
    .map_err(|e| e.to_string())?;
    ArtifactId::try_from(hash.as_str()).map_err(|e| e.to_string())
}

fn publish_normalized_source<T: Serialize>(
    store: &ResearchArtifactStore,
    request: &MarketRequest,
    instrument: &str,
    source_spec: (&'static str, &'static str),
    source_ports: &[okx_analysis::query_plan::BoundSeriesSourcePort],
    observations: &[T],
    cancel: &super::cpu_executor::Cancel,
) -> Result<PublishedMarketSource, String> {
    let (source, hash_domain) = source_spec;
    let kind = NormalizedSourceKind::from_name(source)?;
    if hash_domain != kind.hash_domain() || observations.len() > MARKET_SOURCE_MAX_POINTS {
        return Err("COMPOSITION_SOURCE_EVIDENCE_MISMATCH".into());
    }
    let capture_hash = okx_research::canonical_sha256(&(
        hash_domain,
        instrument,
        request.start_ms,
        request.end_ms,
        request.timeframe_ms,
        observations,
    ))
    .map_err(|e| e.to_string())?;
    let mut chunks = Vec::new();
    for chunk in observations.chunks(MARKET_SOURCE_EVIDENCE_CHUNK) {
        if cancel.load(Ordering::Acquire) {
            return Err("CANCELLED".into());
        }
        let id = store.publish_evidence(&chunk).map_err(|e| e.to_string())?.0;
        chunks.push(ArtifactId::try_from(id.as_str()).map_err(|e| e.to_string())?);
    }
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED".into());
    }
    let root = NormalizedSourceManifest {
        schema: NormalizedSourceSchema::V2,
        source: kind,
        instrument: instrument.to_owned(),
        requested_start_ms: request.start_ms,
        requested_end_ms: request.end_ms,
        timeframe_ms: request.timeframe_ms,
        capture_hash: ArtifactId::try_from(capture_hash.as_str()).map_err(|e| e.to_string())?,
        hash_domain: hash_domain.to_owned(),
        source_ports: Some(source_ports),
        observed_points: observations.len(),
        chunk_size: MARKET_SOURCE_EVIDENCE_CHUNK,
        chunks,
        time_basis: kind.time_basis(),
        publication_time_verified: false,
        availability_assumption: kind.availability(),
    };
    root.validate()?;
    let manifest = store.publish_evidence(&root).map_err(|e| e.to_string())?.0;
    Ok((source, capture_hash, manifest))
}

fn publish_composition_source_evidence(
    store: &ResearchArtifactStore,
    row: &Loaded,
    request: &MarketRequest,
    plan: &okx_analysis::query_plan::QueryPlan,
    cancel: &super::cpu_executor::Cancel,
) -> Result<Vec<PublishedMarketSource>, String> {
    use okx_analysis::query_plan::Source;
    plan.composition
        .as_ref()
        .ok_or("COMPOSITION_EVIDENCE_WITHOUT_PLAN")?;
    let mut evidence = Vec::with_capacity(3);
    if plan.sources.contains(&Source::Candles)
        && let Ok(bars) = &row.bars
    {
        evidence.push(publish_normalized_source(
            store,
            request,
            &row.instrument,
            ("candles", "okx.market.candle-source-capture/v1"),
            &capture_source_ports(plan, &row.instrument, Source::Candles)?,
            bars,
            cancel,
        )?);
    }
    if plan.sources.contains(&Source::OpenInterest)
        && let Some(Ok(points)) = &row.oi
    {
        evidence.push(publish_normalized_source(
            store,
            request,
            &row.instrument,
            ("open_interest", "okx.market.oi-source-capture/v1"),
            &capture_source_ports(plan, &row.instrument, Source::OpenInterest)?,
            points,
            cancel,
        )?);
    }
    if plan.sources.contains(&Source::Funding)
        && let Some(Ok(events)) = &row.funding
    {
        evidence.push(publish_normalized_source(
            store,
            request,
            &row.instrument,
            (
                "funding_rate",
                "okx.market.funding-realized-event-source-capture/v1",
            ),
            &capture_source_ports(plan, &row.instrument, Source::Funding)?,
            events,
            cancel,
        )?);
    }
    Ok(evidence)
}
/// Full-universe scores require identical *closed* time coverage for all candidates.
fn complete_rank_history(bars: &[Bar], start: u64, end: u64, step: u64) -> bool {
    okx_analysis::time_series::ClosedRange::strict(start, end, step)
        .is_ok_and(|window| window.coverage(bars.iter().map(|bar| bar.time)).complete)
}
/// Rank is globally valid only when every candidate has complete evidence.
fn sort_market_rows(
    rows: &mut [MarketRow],
    sort: Option<&MarketSort>,
    global_rank: bool,
) -> Result<(), String> {
    if global_rank
        && (sort.is_none()
            || rows.iter().any(|row| {
                row.quality != MarketQuality::Complete
                    || sort.is_some_and(|s| row.metric(&s.field).is_none_or(|n| !n.is_finite()))
            }))
    {
        return Err("GLOBAL_RANK_SOURCE_INCOMPLETE".into());
    }
    if let Some(sort) = sort {
        rows.sort_by(|a, b| {
            let order = a
                .metric(&sort.field)
                .partial_cmp(&b.metric(&sort.field))
                .unwrap_or(std::cmp::Ordering::Equal);
            let primary = if sort.descending {
                order.reverse()
            } else {
                order
            };
            primary.then_with(|| a.instrument.cmp(&b.instrument))
        });
    }
    Ok(())
}
#[cfg(test)]
fn compute_row(
    row: Loaded,
    request: &MarketRequest,
    peer: Option<&Vec<Bar>>,
) -> Result<Value, String> {
    let checked = request
        .composition
        .clone()
        .map(|c| {
            let count = (request.end_ms - request.start_ms) / request.timeframe_ms;
            okx_analysis::query_plan::CheckedComposition::compile(*c, count)
        })
        .transpose()?;
    let needs_candles =
        checked.as_ref().is_some_and(|plan| {
            plan.sources()
                .contains(&okx_analysis::query_plan::Source::Candles)
        }) || planner::AnalysisPlan::build(&request.fields, request.start_ms, request.end_ms)?
            .sources
            .contains("candles");
    compute_row_checked(row, request, peer, checked.as_ref(), needs_candles)
}
#[cfg(test)]
fn compute_row_checked(
    row: Loaded,
    request: &MarketRequest,
    peer: Option<&Vec<Bar>>,
    composition: Option<&okx_analysis::query_plan::CheckedComposition>,
    needs_candles: bool,
) -> Result<Value, String> {
    let mut checked = planner::AnalysisPlan::compile_market(request)?;
    checked.composition = composition.cloned();
    compute_row_planned(row, request, peer, &checked, needs_candles)
}
#[cfg(test)]
fn compute_row_planned(
    row: Loaded,
    request: &MarketRequest,
    peer: Option<&Vec<Bar>>,
    plan: &okx_analysis::query_plan::QueryPlan,
    needs_candles: bool,
) -> Result<Value, String> {
    serde_json::to_value(compute_market_row(row, request, peer, plan, needs_candles)?)
        .map_err(|error| error.to_string())
}

fn compute_market_row(
    row: Loaded,
    request: &MarketRequest,
    peer: Option<&Vec<Bar>>,
    plan: &okx_analysis::query_plan::QueryPlan,
    needs_candles: bool,
) -> Result<MarketRow, String> {
    if plan.operators.len() != request.fields.len()
        || plan.result_projection.len() != request.fields.len()
        || plan
            .operators
            .iter()
            .zip(&plan.result_projection)
            .zip(&request.fields)
            .any(|((descriptor, projection), field)| {
                descriptor.id != *projection
                    || serde_json::to_value(descriptor.id).ok().as_ref() != Some(&json!(field))
            })
    {
        return Err("COMPILED_PLAN_PROJECTION_MISMATCH".into());
    }
    let composition = plan.composition.as_ref();
    let mut gaps = Vec::new();
    // A source-specific metric does not imply that candle observations exist.
    // Preserve candle coverage for mixed queries and composed price series,
    // but report N/A (null) when the typed plan excludes candle sources.
    let candles_available = row.bars.is_ok();
    let bars = match row.bars {
        Ok(b) => b,
        Err(e) => {
            if needs_candles {
                gaps.push(MarketGap::source_failure(&e));
            }
            Arc::new(Vec::new())
        }
    };
    let close_column =
        okx_analysis::operators::NumericColumn::from_values(bars.iter().map(|b| b.close));
    let close = &close_column.values;
    let high = bars.iter().map(|b| b.high).collect::<Vec<_>>();
    let low = bars.iter().map(|b| b.low).collect::<Vec<_>>();
    let volume = bars.iter().map(|b| b.volume).collect::<Vec<_>>();
    let candle_coverage = needs_candles
        .then(|| {
            okx_analysis::time_series::ClosedRange::strict(
                request.start_ms,
                request.end_ms,
                request.timeframe_ms,
            )
            .ok()
            .map(|range| range.coverage(bars.iter().map(|bar| bar.time)))
        })
        .flatten();
    let incomplete_candles = needs_candles
        && candle_coverage
            .as_ref()
            .is_none_or(|coverage| !coverage.complete);
    if !bars.is_empty() && incomplete_candles {
        gaps.push(MarketGap::CandleRangeIncompleteOrGapped);
        // Preserve the precise public reason alongside the new typed evidence.
        if bars
            .windows(2)
            .any(|pair| pair[0].time.checked_add(request.timeframe_ms) != Some(pair[1].time))
        {
            gaps.push(MarketGap::CandleInteriorGap);
        }
    }
    let oi_coverage = row
        .oi
        .as_ref()
        .and_then(|source| source.as_ref().ok())
        .and_then(|points| {
            okx_analysis::time_series::ClosedRange::strict(
                request.start_ms,
                request.end_ms,
                request.timeframe_ms,
            )
            .ok()
            .map(|range| range.coverage(points.iter().map(|(time, _)| *time)))
        });
    let composition_oi = composition.is_some_and(|plan| {
        plan.sources()
            .contains(&okx_analysis::query_plan::Source::OpenInterest)
    });
    let composition_funding = composition.is_some_and(|plan| {
        plan.sources()
            .contains(&okx_analysis::query_plan::Source::Funding)
    });
    let capture_oi = composition.is_some()
        && plan
            .sources
            .contains(&okx_analysis::query_plan::Source::OpenInterest);
    let capture_funding = composition.is_some()
        && plan
            .sources
            .contains(&okx_analysis::query_plan::Source::Funding);
    if request.fields.iter().any(|field| field == "oi_change") || composition_oi {
        if let Some(Err(_)) = &row.oi {
            gaps.push(MarketGap::OiSourceUnavailable);
        } else if oi_coverage
            .as_ref()
            .is_none_or(|coverage| !coverage.complete)
        {
            gaps.push(MarketGap::OiRangeIncompleteOrGapped);
        }
        if composition_oi {
            gaps.push(MarketGap::OiPublicationTimeUnverified);
        }
    }
    let funding_requested = request.fields.iter().any(|field| field == "funding_sum");
    if funding_requested || composition_funding {
        // Funding history exposes event time and an eventual realized rate,
        // but not the moment that value became publicly available. Preserve
        // the retrospective sum while refusing to certify it as causal input.
        match &row.funding {
            Some(Ok(_)) => gaps.push(MarketGap::FundingPublicationTimeUnverified),
            Some(Err(reason)) => {
                let reason = MarketGap::source_failure(reason);
                if matches!(
                    reason,
                    MarketGap::FundingRealizedRateUnavailable
                        | MarketGap::FundingRealizedRateInvalid
                        | MarketGap::FundingConflictingEventTimestamp
                ) {
                    gaps.push(reason);
                }
                gaps.push(MarketGap::FundingSourceUnavailable);
            }
            None => gaps.push(MarketGap::FundingSourceUnavailable),
        }
    }
    let spread_requested = request.fields.iter().any(|field| field == "spread_bps");
    if spread_requested {
        // ResearchTicker has bid/ask but no observation/publication timestamp.
        // A current quote must never masquerade as historical interval data.
        gaps.push(MarketGap::SpreadCurrentSnapshotNotHistorical);
    }
    let mut metrics = BTreeMap::new();
    let mut units = BTreeMap::new();
    for (field, descriptor) in request.fields.iter().zip(&plan.operators) {
        let op = descriptor.id;
        let param =
            |name: &str, default: f64| plan.parameters.get(name).copied().unwrap_or(default);
        let value = match op {
            Operator::SpreadBps => {
                row.ticker
                    .as_ref()
                    .and_then(|t| t.as_ref().ok())
                    .and_then(|t| {
                        let bid = t.bid_price.parse::<f64>().ok()?;
                        let ask = t.ask_price.parse::<f64>().ok()?;
                        (bid.is_finite() && ask.is_finite() && bid > 0.0 && ask >= bid)
                            .then_some((ask - bid) / ((ask + bid) / 2.0) * 10000.0)
                    })
            }
            Operator::FundingSum => row
                .funding
                .as_ref()
                .and_then(|v| v.as_ref().ok())
                .map(|v| v.iter().map(|(_, v)| v).sum()),
            Operator::PearsonCorrelation => peer.and_then(|peer| {
                let a = log_returns(&bars, request.timeframe_ms)?;
                let b = log_returns(peer, request.timeframe_ms)?;
                let (pairs, _) =
                    okx_analysis::time_series::align_exact_at(&a, &b, request.end_ms).ok()?;
                okx_analysis::operators::correlation_pairs(&pairs)
            }),
            Operator::VolumeChange => {
                scalar(op, close, &high, &low, &volume, 14, request.timeframe_ms)?
            }
            Operator::OiChange => row
                .oi
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .filter(|_| {
                    oi_coverage
                        .as_ref()
                        .is_some_and(|coverage| coverage.complete)
                })
                .and_then(|r| r.first().zip(r.last()))
                .filter(|(a, _)| a.1 > 0.0)
                .map(|(a, b)| b.1 / a.1 - 1.0),
            Operator::PositionSize => {
                let aux = [
                    param("budget", f64::NAN),
                    param("price", f64::NAN),
                    param("stop_distance", f64::NAN),
                ];
                if aux.iter().any(|v| v.is_nan()) {
                    None
                } else {
                    scalar(op, &[1.0], &[], &[], &aux, 14, request.timeframe_ms)?
                }
            }
            Operator::CostEstimate => {
                let aux = [
                    param("notional", f64::NAN),
                    param("fee_bps", f64::NAN),
                    param("slippage_bps", f64::NAN),
                ];
                if aux.iter().any(|v| v.is_nan()) {
                    None
                } else {
                    scalar(op, &[1.0], &[], &[], &aux, 14, request.timeframe_ms)?
                }
            }
            _ => {
                let period = match op {
                    Operator::Ema => param("ema_period", 14.0),
                    Operator::Atr => param("atr_period", 14.0),
                    Operator::Rsi => param("rsi_period", 14.0),
                    _ => 14.0,
                };
                scalar(
                    op,
                    close,
                    &high,
                    &low,
                    &[],
                    period as usize,
                    request.timeframe_ms,
                )?
            }
        };
        let value = if incomplete_candles
            && !matches!(
                op,
                Operator::SpreadBps
                    | Operator::FundingSum
                    | Operator::OiChange
                    | Operator::PositionSize
                    | Operator::CostEstimate
            ) {
            None
        } else {
            value
        };
        if value.is_none() {
            gaps.push(MarketGap::MissingInputOrMinimumSamples(field.clone()));
        }
        metrics.insert(
            field.clone(),
            value.filter(|v| v.is_finite()).map(MarketMetric::Number),
        );
        units.insert(field.clone(), MarketUnit::from(registry(op).output_unit));
    }
    let mut composition_quality = BTreeMap::new();
    let mut source_alignment = None;
    let mut funding_event_alignment = None;
    if let Some(composition) = composition {
        let source_dependencies = composition.result_sources();
        let composition_ohlcv = ["open", "high", "low", "volume"]
            .iter()
            .any(|name| composition.uses_source(name));
        // A missing candle in a close-only graph also requires exact-grid
        // evaluation. Compacting the remaining bars would hide the null's
        // origin and shift rolling windows across the missing timestamp.
        let evaluated =
            if composition_oi || composition_funding || composition_ohlcv || incomplete_candles {
                let count = ((request.end_ms - request.start_ms) / request.timeframe_ms) as usize;
                let mut prices = vec![f64::NAN; count];
                // Allocate only projected dependencies. Unused OHLC branches do
                // not consume buffers or cause any extra source reads.
                let mut opens = composition
                    .uses_source("open")
                    .then(|| vec![f64::NAN; count]);
                let mut highs = composition
                    .uses_source("high")
                    .then(|| vec![f64::NAN; count]);
                let mut lows = composition
                    .uses_source("low")
                    .then(|| vec![f64::NAN; count]);
                let mut volumes = composition
                    .uses_source("volume")
                    .then(|| vec![f64::NAN; count]);
                let range = okx_analysis::time_series::ClosedRange::strict(
                    request.start_ms,
                    request.end_ms,
                    request.timeframe_ms,
                )?;
                for bar in bars.iter() {
                    if let Some(offset) = bar.time.checked_sub(request.start_ms)
                        && offset.is_multiple_of(request.timeframe_ms)
                    {
                        let index = (offset / request.timeframe_ms) as usize;
                        if let Some(slot) = prices.get_mut(index) {
                            *slot = bar.close;
                            if let Some(column) = &mut opens {
                                column[index] = bar.open;
                            }
                            if let Some(column) = &mut highs {
                                column[index] = bar.high;
                            }
                            if let Some(column) = &mut lows {
                                column[index] = bar.low;
                            }
                            if let Some(column) = &mut volumes {
                                column[index] = bar.volume;
                            }
                        }
                    }
                }
                let oi_grid = if composition_oi {
                    let points = row
                        .oi
                        .as_ref()
                        .and_then(|source| source.as_ref().ok())
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    Some(range.align_event_values(points.iter().copied())?)
                } else {
                    None
                };
                let open_interest = oi_grid
                    .as_ref()
                    .map(|grid| grid.values.as_slice())
                    .unwrap_or(&[]);
                let funding_grid = if composition_funding {
                    let events = row
                        .funding
                        .as_ref()
                        .and_then(|source| source.as_ref().ok())
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    Some(range.align_event_values(events.iter().copied())?)
                } else {
                    None
                };
                let funding_rate = funding_grid
                    .as_ref()
                    .map(|grid| grid.values.as_slice())
                    .unwrap_or(&[]);
                if composition_funding {
                    let grid = funding_grid.as_ref().expect("required funding grid");
                    funding_event_alignment = Some(FundingEventAlignment {
                        join_semantics: JoinSemantics::ExactEventTimestampNoForwardFill,
                        rate_basis: FundingRateBasis::RealizedSettlementRate,
                        observed_events: row
                            .funding
                            .as_ref()
                            .and_then(|v| v.as_ref().ok())
                            .map(Vec::len),
                        aligned_events: grid.aligned_events,
                        off_grid_events: grid.off_grid_events,
                        first_off_grid_ms: grid.first_off_grid_ms,
                        first_empty_grid_ms: grid.first_empty_grid_ms,
                        expected_events: (),
                        publication_time_verified: false,
                        last_bar_has_event: funding_rate.last().is_some_and(Option::is_some),
                    });
                }
                if composition_oi {
                    let (mut candle_points, mut oi_points, mut aligned, mut paired_returns) =
                        (0usize, 0usize, 0usize, 0usize);
                    let (mut first_unaligned_ms, mut prior_return_pair) = (None, false);
                    for (i, (&price, &oi)) in prices.iter().zip(open_interest).enumerate() {
                        let candle_present = price.is_finite();
                        let oi_present = oi.is_some();
                        candle_points += usize::from(candle_present);
                        oi_points += usize::from(oi_present);
                        aligned += usize::from(candle_present && oi_present);
                        if !(candle_present && oi_present) && first_unaligned_ms.is_none() {
                            first_unaligned_ms =
                                Some(request.start_ms + i as u64 * request.timeframe_ms);
                        }
                        let return_pair =
                            price.is_finite() && price > 0.0 && oi.is_some_and(|v| v > 0.0);
                        if i > 0 && prior_return_pair && return_pair {
                            paired_returns += 1;
                        }
                        prior_return_pair = return_pair;
                    }
                    source_alignment = Some(SourceAlignment {
                        join_semantics: JoinSemantics::ExactClosedBarTimestampNoForwardFill,
                        expected_observations: count,
                        observed_candle_observations: candle_points,
                        observed_oi_observations: oi_points,
                        aligned_observations: aligned,
                        paired_return_observations: paired_returns,
                        first_unaligned_ms,
                        oi_off_grid_events: oi_grid.as_ref().map(|grid| grid.off_grid_events),
                        oi_first_off_grid_ms: oi_grid
                            .as_ref()
                            .and_then(|grid| grid.first_off_grid_ms),
                        oi_publication_time_verified: false,
                    });
                }
                composition.evaluate_with_candle_sources_diagnostics(
                    &prices,
                    okx_analysis::query_plan::CandlePriceInputs {
                        open: opens.as_deref(),
                        high: highs.as_deref(),
                        low: lows.as_deref(),
                        volume: volumes.as_deref(),
                    },
                    composition_oi.then_some(open_interest),
                    composition_funding.then_some(funding_rate),
                )?
            } else {
                composition.evaluate_with_diagnostics(close)
            };
        let (evaluated, null_causes) = evaluated;
        for (id, (value, unit)) in evaluated {
            let dependencies = &source_dependencies[&id];
            let origin_event_ms = null_causes.get(&id).and_then(|cause| {
                (cause.origin_index as u64)
                    .checked_mul(request.timeframe_ms)
                    .and_then(|offset| request.start_ms.checked_add(offset))
            });
            let depends_on_oi =
                dependencies.contains(&okx_analysis::query_plan::Source::OpenInterest);
            let depends_on_funding =
                dependencies.contains(&okx_analysis::query_plan::Source::Funding);
            let missing_candles = incomplete_candles
                && dependencies.contains(&okx_analysis::query_plan::Source::Candles);
            let missing_oi = depends_on_oi
                && oi_coverage
                    .as_ref()
                    .is_none_or(|coverage| !coverage.complete);
            let missing_funding = depends_on_funding && !matches!(&row.funding, Some(Ok(_)));
            // Event-time alone does not prove a historical OI observation was
            // available at decision time. Never certify an OI-derived signal.
            let unavailable_causal_oi = depends_on_oi
                && matches!(
                    unit,
                    okx_analysis::query_plan::Unit::Boolean
                        | okx_analysis::query_plan::Unit::Event
                        | okx_analysis::query_plan::Unit::OutcomeRatio
                );
            let unavailable_causal_funding = depends_on_funding
                && matches!(
                    unit,
                    okx_analysis::query_plan::Unit::Boolean
                        | okx_analysis::query_plan::Unit::Event
                        | okx_analysis::query_plan::Unit::OutcomeRatio
                );
            let value = if missing_candles
                || missing_oi
                || missing_funding
                || unavailable_causal_oi
                || unavailable_causal_funding
            {
                None
            } else {
                value
            };
            let mut issues = Vec::new();
            if missing_candles {
                issues.push(MarketIssue::SourceGap {
                    source: NormalizedSourceKind::Candles,
                    reason: MarketIssueReason::CandleRangeIncompleteOrGapped,
                    first_missing_ms: Some(
                        candle_coverage.as_ref().and_then(|c| c.first_missing_ms),
                    ),
                    origin_step: null_causes.get(&id).map(|c| c.origin_step.clone()),
                    origin_event_ms,
                    causal_null_reason: null_causes
                        .get(&id)
                        .map(|c| MarketIssueReason::from_causal(c.reason))
                        .transpose()?,
                });
            }
            if missing_oi {
                issues.push(MarketIssue::SourceGap {
                    source: NormalizedSourceKind::OpenInterest,
                    reason: MarketIssueReason::OiRangeIncompleteOrGapped,
                    first_missing_ms: Some(oi_coverage.as_ref().and_then(|c| c.first_missing_ms)),
                    origin_step: null_causes.get(&id).map(|c| c.origin_step.clone()),
                    origin_event_ms,
                    causal_null_reason: null_causes
                        .get(&id)
                        .map(|c| MarketIssueReason::from_causal(c.reason))
                        .transpose()?,
                });
            }
            if missing_funding {
                issues.push(MarketIssue::SourceGap {
                    source: NormalizedSourceKind::FundingRate,
                    reason: MarketIssueReason::FundingSourceUnavailable,
                    first_missing_ms: None,
                    origin_step: null_causes.get(&id).map(|c| c.origin_step.clone()),
                    origin_event_ms,
                    causal_null_reason: null_causes
                        .get(&id)
                        .map(|c| MarketIssueReason::from_causal(c.reason))
                        .transpose()?,
                });
            }
            if unavailable_causal_oi {
                gaps.push(MarketGap::CausalAvailabilityUnverified(id.clone()));
                issues.push(MarketIssue::SourceUnavailable {
                    source: NormalizedSourceKind::OpenInterest,
                    reason: MarketIssueReason::CausalPublicationTimeUnverified,
                });
            }
            if unavailable_causal_funding {
                gaps.push(MarketGap::CausalAvailabilityUnverified(id.clone()));
                issues.push(MarketIssue::SourceUnavailable {
                    source: NormalizedSourceKind::FundingRate,
                    reason: MarketIssueReason::CausalPublicationTimeUnverified,
                });
            }
            if value.is_none() {
                gaps.push(if unit == okx_analysis::query_plan::Unit::OutcomeRatio {
                    MarketGap::OutcomeUnconfirmed(id.clone())
                } else {
                    MarketGap::MissingInputOrMinimumSamples(id.clone())
                });
                if issues.is_empty() {
                    if let Some(cause) = null_causes.get(&id) {
                        issues.push(MarketIssue::NullOrigin {
                            reason: MarketIssueReason::from_causal(cause.reason)?,
                            origin_step: cause.origin_step.clone(),
                            origin_event_ms,
                        });
                    } else {
                        issues.push(MarketIssue::Reason {
                            reason: if unit == okx_analysis::query_plan::Unit::OutcomeRatio {
                                MarketIssueReason::OutcomeUnconfirmed
                            } else {
                                MarketIssueReason::MissingInputOrWarmup
                            },
                        });
                    }
                }
            }
            let status = if value.is_none() {
                CompositionStatus::Unavailable
            } else if depends_on_oi || depends_on_funding {
                CompositionStatus::RetrospectivePublicationUnverified
            } else {
                CompositionStatus::AvailableAtClosedBar
            };
            composition_quality.insert(
                id.clone(),
                CompositionQuality {
                    status,
                    dependencies: dependencies.clone(),
                    issues,
                },
            );
            let metric = match unit {
                okx_analysis::query_plan::Unit::Boolean | okx_analysis::query_plan::Unit::Event => {
                    value.map(|v| MarketMetric::Boolean(v == 1.0))
                }
                _ => value.map(MarketMetric::Number),
            };
            metrics.insert(id.clone(), metric);
            match unit {
                okx_analysis::query_plan::Unit::Price
                | okx_analysis::query_plan::Unit::Contracts
                | okx_analysis::query_plan::Unit::NativeVolume
                | okx_analysis::query_plan::Unit::Ratio
                | okx_analysis::query_plan::Unit::Coefficient
                | okx_analysis::query_plan::Unit::Boolean
                | okx_analysis::query_plan::Unit::Event
                | okx_analysis::query_plan::Unit::OutcomeRatio => {}
                _ => return Err("composition:UNEXPECTED_UNIT".into()),
            }
            units.insert(id, MarketUnit::Shared(unit));
        }
    }
    let source_captures = if composition.is_some() {
        let mut captures = BTreeMap::new();
        if capture_oi {
            let capture = row
                .oi
                .as_ref()
                .and_then(|source| source.as_ref().ok())
                .map(|points| -> Result<SourceCapture, String> {
                    let hash = capture_hash(
                        NormalizedSourceKind::OpenInterest,
                        &row.instrument,
                        request,
                        points,
                    )?;
                    Ok(SourceCapture::OpenInterest {
                        capture_hash: hash,
                        requested_start_ms: request.start_ms,
                        requested_end_ms: request.end_ms,
                        timeframe_ms: request.timeframe_ms,
                        observed_points: points.len(),
                        first_event_ms: points.first().map(|(time, _)| *time),
                        last_event_ms: points.last().map(|(time, _)| *time),
                        publication_time_verified: false,
                        evidence_artifact: None,
                    })
                })
                .transpose()?;
            captures.insert(NormalizedSourceKind::OpenInterest, capture);
        }
        if capture_funding {
            let capture = row
                .funding
                .as_ref()
                .and_then(|source| source.as_ref().ok())
                .map(|events| -> Result<SourceCapture, String> {
                    let hash = capture_hash(
                        NormalizedSourceKind::FundingRate,
                        &row.instrument,
                        request,
                        events,
                    )?;
                    Ok(SourceCapture::FundingRate {
                        capture_hash: hash,
                        requested_start_ms: request.start_ms,
                        requested_end_ms: request.end_ms,
                        timeframe_ms: request.timeframe_ms,
                        observed_events: events.len(),
                        first_event_ms: events.first().map(|(time, _)| *time),
                        last_event_ms: events.last().map(|(time, _)| *time),
                        rate_basis: FundingRateBasis::RealizedSettlementRate,
                        publication_time_verified: false,
                        expected_events: (),
                        evidence_artifact: None,
                    })
                })
                .transpose()?;
            captures.insert(NormalizedSourceKind::FundingRate, capture);
        }
        let candle_capture = (needs_candles && candles_available)
            .then(|| -> Result<SourceCapture, String> {
                let hash = capture_hash(
                    NormalizedSourceKind::Candles,
                    &row.instrument,
                    request,
                    bars.as_ref(),
                )?;
                Ok(SourceCapture::Candles {
                    capture_hash: hash,
                    observed_points: bars.len(),
                    availability: ClosedBarAvailability::AfterClose,
                    evidence_artifact: None,
                })
            })
            .transpose()?;
        captures.insert(NormalizedSourceKind::Candles, candle_capture);
        Some(captures)
    } else {
        None
    };
    let mut metric_time_basis = BTreeMap::new();
    if let Some(composition) = composition {
        for (id, sources) in composition.result_sources() {
            if sources.contains(&okx_analysis::query_plan::Source::Funding) {
                metric_time_basis
                    .insert(id, MetricTimeBasis::FundingEventTimePublicationUnverified);
            } else if sources.contains(&okx_analysis::query_plan::Source::OpenInterest) {
                metric_time_basis.insert(id, MetricTimeBasis::OiEventTimePublicationUnverified);
            }
        }
    }
    if spread_requested {
        metric_time_basis.insert(
            "spread_bps".into(),
            MetricTimeBasis::CurrentSnapshotUnaligned,
        );
    }
    let funding_observations = funding_requested.then(|| {
        metric_time_basis.insert(
            "funding_sum".into(),
            MetricTimeBasis::FundingEventTimePublicationUnverified,
        );
        row.funding
            .as_ref()
            .and_then(|source| source.as_ref().ok())
            .map(|events| FundingObservations::new(events))
    });
    Ok(MarketRow {
        instrument: row.instrument,
        metrics,
        units,
        parameters: MarketParameters {
            ema_period: plan.parameters.get("ema_period").copied(),
            atr_period: plan.parameters.get("atr_period").copied(),
            rsi_period: plan.parameters.get("rsi_period").copied(),
        },
        source_start_ms: bars.first().map(|b| b.time),
        source_end_ms: bars.last().map(|b| b.time),
        unclosed_candles_excluded: row.excluded,
        candle_coverage,
        quality: if gaps.is_empty() {
            MarketQuality::Complete
        } else {
            MarketQuality::Partial
        },
        gaps,
        composition_quality: composition.is_some().then_some(composition_quality),
        oi_coverage: (request.fields.iter().any(|field| field == "oi_change") || composition_oi)
            .then_some(oi_coverage),
        source_captures,
        source_alignment,
        funding_event_alignment,
        funding_observations,
        metric_time_basis,
        source_integrity: None,
        evidence_source_index: None,
    })
}

/// Closed-bar log returns indexed by the *later* candle. Missing, duplicate,
/// out-of-order, nonpositive and nonfinite prices invalidate the series.
fn log_returns(
    bars: &[Bar],
    timeframe_ms: u64,
) -> Option<Vec<okx_analysis::time_series::TimedValue>> {
    if bars.len() < 2 || timeframe_ms == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bars.len() - 1);
    for pair in bars.windows(2) {
        if pair[1].time != pair[0].time.checked_add(timeframe_ms)?
            || !pair[0].close.is_finite()
            || !pair[1].close.is_finite()
            || pair[0].close <= 0.0
            || pair[1].close <= 0.0
        {
            return None;
        }
        out.push(okx_analysis::time_series::TimedValue {
            time_ms: pair[1].time,
            // Candle time is its OPEN; its return is not known until CLOSE.
            available_at_ms: pair[1].time.checked_add(timeframe_ms)?,
            value: (pair[1].close / pair[0].close).ln(),
        });
    }
    Some(out)
}
#[cfg(test)]
fn pairwise_matrix(loaded: &[Loaded], timeframe_ms: u64, end_ms: u64) -> Value {
    serde_json::to_value(compute_correlation_matrix(loaded, timeframe_ms, end_ms)).unwrap()
}

fn compute_correlation_matrix(
    loaded: &[Loaded],
    timeframe_ms: u64,
    end_ms: u64,
) -> CorrelationMatrix {
    let series = loaded
        .iter()
        .map(|row| {
            row.bars
                .as_ref()
                .ok()
                .and_then(|bars| log_returns(bars, timeframe_ms))
        })
        .collect::<Vec<_>>();
    let mut values = Vec::with_capacity(loaded.len());
    let mut counts = Vec::with_capacity(loaded.len());
    // Upper triangle only: source coverage already describes the diagonal,
    // and the other half has the same timestamps with reversed ownership.
    let mut pair_diagnostics = Vec::new();
    let mut complete = true;
    for (left_idx, left) in series.iter().enumerate() {
        let mut row = Vec::with_capacity(series.len());
        let mut samples = Vec::with_capacity(series.len());
        for (right_idx, right) in series.iter().enumerate() {
            let (correlation, n) = match (left, right) {
                (Some(a), Some(b)) => match okx_analysis::time_series::align_exact_at(a, b, end_ms)
                {
                    Ok((pairs, alignment)) => {
                        let correlation = okx_analysis::operators::correlation_pairs(&pairs);
                        if left_idx < right_idx {
                            pair_diagnostics.push(PairDiagnostic::Aligned {
                                left_index: left_idx,
                                right_index: right_idx,
                                matched: alignment.matched,
                                left_unmatched: alignment.left_unmatched,
                                right_unmatched: alignment.right_unmatched,
                                first_unmatched_ms: alignment.first_unmatched_ms,
                                left_unavailable_at_cutoff: alignment.left_unavailable,
                                right_unavailable_at_cutoff: alignment.right_unavailable,
                                first_unavailable_ms: alignment.first_unavailable_ms,
                                reason: if correlation.is_some() {
                                    CorrelationReason::Available
                                } else if alignment.matched < 30 {
                                    CorrelationReason::InsufficientCommonPairs
                                } else {
                                    CorrelationReason::ZeroVarianceOrNonfiniteCorrelation
                                },
                            });
                        }
                        (correlation, alignment.matched)
                    }
                    Err(reason) => {
                        if left_idx < right_idx {
                            pair_diagnostics.push(PairDiagnostic::Unavailable {
                                left_index: left_idx,
                                right_index: right_idx,
                                matched: 0,
                                reason: if reason == "ALIGNMENT_INVALID_AVAILABILITY" {
                                    CorrelationReason::AlignmentInvalidAvailability
                                } else {
                                    CorrelationReason::AlignmentDuplicateOrUnorderedTime
                                },
                            });
                        }
                        (None, 0)
                    }
                },
                _ => {
                    if left_idx < right_idx {
                        pair_diagnostics.push(PairDiagnostic::Unavailable {
                            left_index: left_idx,
                            right_index: right_idx,
                            matched: 0,
                            reason: CorrelationReason::SourceSeriesUnavailableOrGapped,
                        });
                    }
                    (None, 0)
                }
            };
            if correlation.is_none() {
                complete = false;
            }
            row.push(correlation);
            samples.push(n);
        }
        values.push(row);
        counts.push(samples);
    }
    let per_source = series
        .iter()
        .map(|samples| {
            samples.as_ref().and_then(|s| {
                okx_analysis::time_series::align_exact_at(s, s, end_ms)
                    .ok()
                    .map(|(_, counts)| counts)
            })
        })
        .collect::<Vec<_>>();
    let usable_samples = per_source
        .iter()
        .map(|counts| counts.map(|counts| counts.left_usable))
        .collect::<Vec<_>>();
    let source_coverage = loaded
        .iter()
        .zip(series.iter())
        .zip(per_source.iter())
        .map(|((source, returns), counts)| match (returns, counts) {
            (Some(returns), Some(counts)) => CorrelationSourceCoverage {
                instrument: source.instrument.clone(),
                source_state: CorrelationSourceState::ValidClosedReturnSeries,
                return_observations: counts.left_total,
                usable_at_cutoff: counts.left_usable,
                not_available_at_cutoff: counts.left_unavailable,
                nonfinite_observations: counts.left_nonfinite,
                first_return_event_ms: returns.first().map(|v| v.time_ms),
                last_return_event_ms: returns.last().map(|v| v.time_ms),
            },
            _ => CorrelationSourceCoverage {
                instrument: source.instrument.clone(),
                source_state: if source.bars.is_err() {
                    CorrelationSourceState::SourceUnavailable
                } else {
                    CorrelationSourceState::InvalidOrGappedClosedCandles
                },
                return_observations: 0,
                usable_at_cutoff: 0,
                not_available_at_cutoff: 0,
                nonfinite_observations: 0,
                first_return_event_ms: None,
                last_return_event_ms: None,
            },
        })
        .collect();
    CorrelationMatrix {
        basis: CorrelationBasis::AlignedClosedBarLogReturns,
        instruments: loaded.iter().map(|r| r.instrument.clone()).collect(),
        values,
        sample_counts: counts,
        usable_samples,
        source_coverage,
        pair_diagnostics,
        join_semantics: JoinSemantics::ExactEventTimeNoForwardFill,
        availability_rule: CorrelationAvailability::CandleCloseBoundary,
        decision_cutoff_ms: end_ms,
        quality: if complete {
            MarketQuality::Complete
        } else {
            MarketQuality::Partial
        },
    }
}

#[cfg(test)]
#[path = "tests/market.rs"]
mod tests;
#[cfg(test)]
mod performance_fixtures {
    use super::*;
    #[test]
    fn prepared_screen_8x100_latency_and_response_budget() {
        let request:MarketRequest=serde_json::from_value(json!({"action":"screen","instruments":["BTC-USDT"],"fields":["returns","realized_volatility","spread_bps"],"timeframe_ms":60000,"start_ms":0,"end_ms":6000000})).unwrap();
        let run = || {
            let mut rows = Vec::new();
            for symbol in 0..8 {
                let bars = (0..100)
                    .map(|i| Bar {
                        time: i * 60000,
                        open: 100.0,
                        high: 102.0,
                        low: 99.0,
                        close: 100.0 + i as f64,
                        volume: 1.0,
                        funding_rate: None,
                    })
                    .collect();
                let ticker: okx_research_protocol::research_ipc::ResearchTicker =
                    serde_json::from_value(
                        json!({"instId":format!("fixture-{symbol}"),"bidPx":"100","askPx":"100.1"}),
                    )
                    .unwrap();
                rows.push(
                    compute_row(
                        Loaded {
                            instrument: format!("fixture-{symbol}"),
                            bars: Ok(Arc::new(bars)),
                            ticker: Some(Ok(ticker)),
                            funding: None,
                            oi: None,
                            excluded: Some(1),
                        },
                        &request,
                        None,
                    )
                    .unwrap(),
                );
            }
            serde_json::to_vec(
                &json!({"rows":rows,"returned_rows":8,"total_rows":8,"next_cursor":null}),
            )
            .unwrap()
        };
        for _ in 0..5 {
            run();
        }
        let mut times = Vec::new();
        let mut bytes = 0;
        for _ in 0..30 {
            let t = std::time::Instant::now();
            bytes = run().len();
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        assert!(times[28] <= 1000.0);
        assert!(bytes <= 8192);
        println!(
            "ANALYTICS_PERF_JSON:{}",
            json!({"screen_8x100":{"build":if cfg!(debug_assertions){"debug"}else{"release"},"stage":"native fixture compute/projection/serialization; HTTP and physical MCP separate","warmups":5,"measurements":30,"p50_ms":times[14],"p95_ms":times[28],"max_ms":times[29],"summary_bytes":bytes}})
        );
    }
}

#[cfg(test)]
#[path = "tests/market_global_rank.rs"]
mod global_rank_tests;
