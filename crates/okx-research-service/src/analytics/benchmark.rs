//! K9 measures the existing replay kernel *inside* the running AnalyticsService.
//! No second agent, Cargo process, controller research owner, exchange I/O, or SQL ledger copy.
use std::{
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

use futures_util::{StreamExt, stream};
use okx_analysis::operators::{EmaParameters, StrategyParameters};
use okx_research::{
    ArtifactId, ResearchArtifactStore,
    strategy_registry::{self as replay, Bar, Costs, Mechanics, ReplaySpec},
};
use okx_research_protocol::analytics::ResearchResultView;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cpu_executor::{CpuExecutor, cpu_worker_budget};

const INSTRUMENTS: usize = 8;
const BARS_PER_INSTRUMENT: usize = 125_000;
const VARIANTS: usize = 64;
const WARMUPS: usize = 5;
const SAMPLES: usize = 30;
const PROFILES: [usize; 3] = [1, 4, 8];
const P95_LIMIT_MS: f64 = 60_000.0;
const SCHEMA: &str = "okx.k9.native-research/v1";
const CODE_VERSION: &str = "518.5-k9-native-process-memory/v1";
const SCOPE: &str = "running_agent_research_kernel; source_and_transport_latency_not_included";
const MEMORY_SCOPE: &str = "whole_process_not_attributed_to_this_job";
const DATA_SOURCE: &str = "deterministic_local_fixture_no_http";
const FULL_SLO: &str = "NOT_EVALUATED_MCP_AND_FINANCE_UNDER_LOAD";
const SIDE_EFFECTS: &str = "research_sqlite_job_and_immutable_artifact_only";
const BAD: &str = "BENCHMARK_RESULT_INVALID";

#[derive(Serialize, Deserialize)]
enum BenchmarkKind {
    #[serde(rename = "k9_native_benchmark")]
    Native,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BenchmarkRoot {
    kind: BenchmarkKind,
    pub(super) producer: Option<crate::producer::Producer>,
    summary: BenchmarkSummary,
    hash: ArtifactId,
    code_version: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BenchmarkSummary {
    schema: String,
    scope: String,
    operating_system: String,
    logical_cpus: usize,
    cpu_workers: usize,
    physical_memory_bytes: Option<u64>,
    peak_process_working_set_bytes: Option<u64>,
    process_memory_observation: MemoryObservation,
    research_memory_reserved_mib: u32,
    research_memory_limit_mib: u32,
    data_source: String,
    instruments: usize,
    bars_per_instrument: usize,
    bars_total: usize,
    variants: usize,
    fixture_hash: ArtifactId,
    result_hash: ArtifactId,
    profiles: Vec<Profile>,
    median_speedup_4_vs_1: Option<f64>,
    profiles_not_evaluated: Vec<usize>,
    full_k9_slo_status: String,
    side_effects: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryObservation {
    scope: String,
    source: String,
    before_peak_bytes: Option<u64>,
    before_resident_bytes: Option<u64>,
    after_resident_bytes: Option<u64>,
    after_peak_bytes: Option<u64>,
    observed_peak_increase_bytes: Option<u64>,
    research_estimate_is_not_observed_rss: bool,
    measurement_quality: String,
    hard_process_rss_limit_enforced: bool,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    workers: usize,
    warmups: usize,
    measurements: usize,
    p50_ms: f64,
    p95_ms: f64,
    max_ms: f64,
    raw_ms: Vec<f64>,
    research_latency_p95_pass: bool,
}

impl Profile {
    fn new(workers: usize, raw_ms: Vec<f64>) -> Result<Self, String> {
        if raw_ms.len() != SAMPLES || raw_ms.iter().any(|ms| !ms.is_finite() || *ms < 0.0) {
            return Err(BAD.into());
        }
        let mut sorted = raw_ms.clone();
        sorted.sort_by(f64::total_cmp);
        Ok(Self {
            workers,
            warmups: WARMUPS,
            measurements: SAMPLES,
            p50_ms: sorted[14],
            p95_ms: sorted[28],
            max_ms: sorted[29],
            raw_ms,
            research_latency_p95_pass: sorted[28] <= P95_LIMIT_MS,
        })
    }
}

impl BenchmarkRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        let s = &self.summary;
        let m = &s.process_memory_observation;
        let expected = PROFILES
            .into_iter()
            .filter(|n| *n <= s.cpu_workers)
            .collect::<Vec<_>>();
        let not_evaluated = PROFILES
            .into_iter()
            .filter(|n| *n > s.cpu_workers)
            .collect::<Vec<_>>();
        if self.code_version != CODE_VERSION
            || s.schema != SCHEMA
            || s.scope != SCOPE
            || s.data_source != DATA_SOURCE
            || s.full_k9_slo_status != FULL_SLO
            || s.side_effects != SIDE_EFFECTS
            || s.logical_cpus == 0
            || s.cpu_workers == 0
            || s.cpu_workers > s.logical_cpus
            || s.instruments != INSTRUMENTS
            || s.bars_per_instrument != BARS_PER_INSTRUMENT
            || s.bars_total != INSTRUMENTS * BARS_PER_INSTRUMENT
            || s.variants != VARIANTS
            || s.research_memory_reserved_mib != 3072
            || s.research_memory_limit_mib != super::budget::MEMORY_TOTAL_MIB
            || s.result_hash != self.hash
            || s.profiles.iter().map(|p| p.workers).collect::<Vec<_>>() != expected
            || s.profiles_not_evaluated != not_evaluated
            || m.scope != MEMORY_SCOPE
            || !m.research_estimate_is_not_observed_rss
            || m.hard_process_rss_limit_enforced
            || m.measurement_quality
                != if s.peak_process_working_set_bytes.is_some() {
                    "process_observed"
                } else {
                    "not_evaluated"
                }
            || m.observed_peak_increase_bytes
                != m.before_peak_bytes
                    .zip(s.peak_process_working_set_bytes)
                    .map(|(before, peak)| peak.saturating_sub(before))
        {
            return Err(BAD.into());
        }
        for p in &s.profiles {
            if *p != Profile::new(p.workers, p.raw_ms.clone())? || p.p50_ms <= 0.0 {
                return Err(BAD.into());
            }
        }
        let speedup = s.profiles.get(1).map(|p| s.profiles[0].p50_ms / p.p50_ms);
        match (speedup, s.median_speedup_4_vs_1) {
            (None, None) => {}
            (Some(expected), Some(actual))
                if actual.is_finite() && (expected - actual).abs() <= expected.abs() * 1e-12 => {}
            _ => return Err(BAD.into()),
        }
        Ok(())
    }
}

pub(super) fn project(
    root: &BenchmarkRoot,
    job_id: &str,
    result_id: &str,
    expires_at_ms: Option<u64>,
    view: ResearchResultView,
) -> Result<Value, String> {
    if !matches!(
        view,
        ResearchResultView::Summary | ResearchResultView::Export
    ) {
        return Err("INVALID_RESULT_VIEW".into());
    }
    // A verified immutable receipt, not a second timing run. The original
    // raw samples and process-scoped observations remain the evidence.
    Ok(serde_json::json!({
        "kind":"k9_native_benchmark",
        "schema":SCHEMA,
        "view":view,
        "job_id":job_id,
        "result_id":result_id,
        "expires_at_ms":expires_at_ms,
        "producer":root.producer,
        "summary":root.summary,
        "hash":root.hash,
        "code_version":root.code_version,
        "integrity":{
            "artifact_checksum_verified":true,
            "profile_statistics_verified":true,
            "semantic_reexecution_verified":false,
            "scope":"original_benchmark_receipt"
        },
        "trading_authority":false,
        "side_effects":"none"
    }))
}

/// A single ordinary bounded research job, with durable result in the current
/// artifact store. Its 3 GiB estimate is held by the caller's shared 4 GiB pool.
pub(super) async fn run(
    cpu: CpuExecutor,
    artifacts: ResearchArtifactStore,
    cancel: Arc<super::cpu_executor::Cancel>,
    producer: Option<crate::producer::Producer>,
) -> Result<String, String> {
    // Baseline precedes the eight-instrument source allocation. High-water
    // changes during fixture construction must be visible in the report.
    let before = super::resource_observation::observe();
    // Run source construction on the existing bounded CPU executor, not on
    // the WSS/SQL/REST async control thread. Fixture never contacts an exchange.
    let source = cpu
        .run(cancel.clone(), move |token| {
            let mut source = Vec::with_capacity(INSTRUMENTS);
            for instrument in 0..INSTRUMENTS {
                if token.load(Ordering::Acquire) {
                    return Err("CANCELLED".into());
                }
                let bars = (0..BARS_PER_INSTRUMENT)
                    .map(|i| {
                        let price = 100.0
                            + (i as f64 / 80.0).sin() * 5.0
                            + i as f64 * 0.0001
                            + instrument as f64 / 10.0;
                        Bar {
                            time: i as u64 * 60_000,
                            open: price,
                            high: price + 1.0,
                            low: price - 1.0,
                            close: price + 0.1,
                            volume: 1.0,
                            funding_rate: Some(0.0),
                        }
                    })
                    .collect::<Vec<_>>();
                source.push(bars);
            }
            let fixture_hash =
                okx_research::canonical_sha256(&source).map_err(|e| e.to_string())?;
            Ok((
                source.into_iter().map(Arc::new).collect::<Vec<_>>(),
                fixture_hash,
            ))
        })
        .await?;
    let (sources, fixture_hash) = source;
    let sources = Arc::new(sources);
    let variants = Arc::new(
        (0..VARIANTS)
            .map(|i| {
                EmaParameters {
                    fast: 2 + i % 16,
                    slow: 40 + i,
                }
                .into()
            })
            .collect::<Vec<_>>(),
    );
    let spec = Arc::new(ReplaySpec {
        strategy_id: "ema_cross_v1".into(),
        parameters: EmaParameters { fast: 20, slow: 50 }.into(),
        mechanics: Mechanics::Linear {
            contract_multiplier: 0.01,
        },
        costs: Costs {
            maker_fee_bps: 1.0,
            taker_fee_bps: 5.0,
            slippage_bps: 2.0,
            observed_funding: true,
        },
        timeframe_ms: 60_000,
        historical_observed: false,
        historical_rules: false,
        historical_fees: false,
        seed: 448,
        stop_fraction: None,
        take_profit_fraction: None,
    });
    let logical_cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let cpu_workers = cpu_worker_budget(logical_cpus);
    let mut profile_rows = Vec::new();
    let mut expected_hashes: Option<Vec<String>> = None;
    let mut measured = before;
    let mut peak_working_set_bytes = before.peak_resident_bytes;
    for requested_workers in PROFILES.into_iter().filter(|count| *count <= cpu_workers) {
        let mut raw_ms = Vec::with_capacity(SAMPLES);
        for iteration in 0..(WARMUPS + SAMPLES) {
            if cancel.load(Ordering::Acquire) {
                return Err("CANCELLED".into());
            }
            let began = Instant::now();
            let hashes = run_grid(
                &cpu,
                &sources,
                &variants,
                &spec,
                cancel.clone(),
                requested_workers,
            )
            .await?;
            if let Some(reference) = &expected_hashes {
                if &hashes != reference {
                    return Err("K9_GRID_NON_DETERMINISTIC".into());
                }
            } else {
                expected_hashes = Some(hashes);
            }
            if iteration >= WARMUPS {
                raw_ms.push(began.elapsed().as_secs_f64() * 1000.0);
            }
            measured = super::resource_observation::observe();
            peak_working_set_bytes = match (peak_working_set_bytes, measured.peak_resident_bytes) {
                (Some(left), Some(right)) => Some(left.max(right)),
                (left, right) => left.or(right),
            };
        }
        profile_rows.push(Profile::new(requested_workers, raw_ms)?);
    }
    let one_median = profile_rows
        .first()
        .ok_or("K9_SINGLE_WORKER_MISSING")?
        .p50_ms;
    let four_median = profile_rows
        .iter()
        .find(|row| row.workers == 4)
        .map(|row| row.p50_ms);
    let result_hash =
        okx_research::canonical_sha256(&expected_hashes).map_err(|e| e.to_string())?;
    let result_hash = ArtifactId::try_from(result_hash).map_err(|e| e.to_string())?;
    let profiles_not_evaluated = PROFILES
        .into_iter()
        .filter(|n| *n > cpu_workers)
        .collect::<Vec<_>>();
    let summary = BenchmarkSummary {
        schema: SCHEMA.into(),
        scope: SCOPE.into(),
        operating_system: std::env::consts::OS.into(),
        logical_cpus,
        cpu_workers,
        physical_memory_bytes: measured.physical_memory_bytes,
        peak_process_working_set_bytes: peak_working_set_bytes,
        process_memory_observation: MemoryObservation {
            scope: MEMORY_SCOPE.into(),
            source: measured.source.into(),
            before_peak_bytes: before.peak_resident_bytes,
            before_resident_bytes: before.resident_bytes,
            after_resident_bytes: measured.resident_bytes,
            after_peak_bytes: measured.peak_resident_bytes,
            observed_peak_increase_bytes: before
                .peak_resident_bytes
                .zip(peak_working_set_bytes)
                .map(|(a, b)| b.saturating_sub(a)),
            research_estimate_is_not_observed_rss: true,
            measurement_quality: if peak_working_set_bytes.is_some() {
                "process_observed"
            } else {
                "not_evaluated"
            }
            .into(),
            hard_process_rss_limit_enforced: false,
        },
        research_memory_reserved_mib: 3072,
        research_memory_limit_mib: super::budget::MEMORY_TOTAL_MIB,
        data_source: DATA_SOURCE.into(),
        instruments: INSTRUMENTS,
        bars_per_instrument: BARS_PER_INSTRUMENT,
        bars_total: INSTRUMENTS * BARS_PER_INSTRUMENT,
        variants: VARIANTS,
        fixture_hash: ArtifactId::try_from(fixture_hash).map_err(|e| e.to_string())?,
        result_hash: result_hash.clone(),
        profiles: profile_rows,
        median_speedup_4_vs_1: four_median.map(|four| one_median / four),
        profiles_not_evaluated,
        full_k9_slo_status: FULL_SLO.into(),
        side_effects: SIDE_EFFECTS.into(),
    };
    let root = BenchmarkRoot {
        kind: BenchmarkKind::Native,
        producer,
        summary,
        hash: result_hash,
        code_version: CODE_VERSION.into(),
    };
    root.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED".into());
    }
    artifacts
        .publish_evidence(&root)
        .map(|(id, _)| id)
        .map_err(|e| e.to_string())
}

/// Exactly the same grid algorithm and bounded CPU permits as ordinary
/// Research::Grid. Requested workers are bounded by cpu_worker_budget().
async fn run_grid(
    cpu: &CpuExecutor,
    sources: &Arc<Vec<Arc<Vec<Bar>>>>,
    variants: &Arc<Vec<StrategyParameters>>,
    spec: &Arc<ReplaySpec>,
    cancel: Arc<super::cpu_executor::Cancel>,
    workers: usize,
) -> Result<Vec<String>, String> {
    let tasks = (0..sources.len()).map(|index| {
        let cpu = cpu.clone();
        let bars = sources[index].clone();
        let variants = variants.clone();
        let spec = spec.clone();
        let token = cancel.clone();
        async move {
            let hash = cpu
                .run(token, move |signal| {
                    replay::grid(&bars, &spec, &variants, &|| signal.load(Ordering::Acquire))
                        .map(|grid| grid.test.hash)
                })
                .await?;
            Ok::<_, String>((index, hash))
        }
    });
    let mut active = stream::iter(tasks).buffer_unordered(workers);
    let mut hashes = vec![String::new(); sources.len()];
    while let Some(done) = active.next().await {
        let (index, hash) = done?;
        hashes[index] = hash;
    }
    Ok(hashes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::{artifact_job_fixtures, jobs};
    use okx_research_protocol::analytics::ResearchRequest;

    fn fixture() -> BenchmarkRoot {
        let hash = ArtifactId::try_from(format!("sha256:{}", "a".repeat(64))).unwrap();
        BenchmarkRoot {
            kind: BenchmarkKind::Native,
            producer: None,
            code_version: CODE_VERSION.into(),
            hash: hash.clone(),
            summary: BenchmarkSummary {
                schema: SCHEMA.into(),
                scope: SCOPE.into(),
                operating_system: "windows".into(),
                logical_cpus: 8,
                cpu_workers: 6,
                physical_memory_bytes: None,
                peak_process_working_set_bytes: None,
                process_memory_observation: MemoryObservation {
                    scope: MEMORY_SCOPE.into(),
                    source: "windows_psapi_process_working_set".into(),
                    before_peak_bytes: None,
                    before_resident_bytes: None,
                    after_resident_bytes: None,
                    after_peak_bytes: None,
                    observed_peak_increase_bytes: None,
                    research_estimate_is_not_observed_rss: true,
                    measurement_quality: "not_evaluated".into(),
                    hard_process_rss_limit_enforced: false,
                },
                research_memory_reserved_mib: 3072,
                research_memory_limit_mib: super::super::budget::MEMORY_TOTAL_MIB,
                data_source: DATA_SOURCE.into(),
                instruments: INSTRUMENTS,
                bars_per_instrument: BARS_PER_INSTRUMENT,
                bars_total: INSTRUMENTS * BARS_PER_INSTRUMENT,
                variants: VARIANTS,
                fixture_hash: hash.clone(),
                result_hash: hash,
                profiles: vec![
                    Profile::new(1, vec![30_000.0; SAMPLES]).unwrap(),
                    Profile::new(4, vec![10_000.0; SAMPLES]).unwrap(),
                ],
                median_speedup_4_vs_1: Some(3.0),
                profiles_not_evaluated: vec![8],
                full_k9_slo_status: FULL_SLO.into(),
                side_effects: SIDE_EFFECTS.into(),
            },
        }
    }

    #[tokio::test]
    async fn completed_benchmark_summary_and_export_read_original_samples_after_reopen() {
        let (directory, service) = artifact_job_fixtures::service();
        let original = fixture();
        original.validate().unwrap();
        // Existing artifacts use JSON object serialization. The typed writer
        // and reader use the same schema; no migration or replay is necessary.
        let original = serde_json::to_value(&original).unwrap();
        let (artifact, _) = service.artifacts.publish_evidence(&original).unwrap();
        let (job, _, _) = service
            .jobs
            .enqueue("benchmark-readback".into(), "b".repeat(64))
            .unwrap();
        service
            .jobs
            .update(&job.id, jobs::State::Running, None, None)
            .unwrap();
        service
            .jobs
            .update(
                &job.id,
                jobs::State::Completed,
                Some(artifact.clone()),
                None,
            )
            .unwrap();
        drop(service);
        let source = crate::independent_source::test_support::RecordedGet::new(Vec::new());
        let service =
            super::super::AnalyticsService::new(directory.clone(), source.client()).unwrap();
        for view in [ResearchResultView::Summary, ResearchResultView::Export] {
            let page = service
                .research(ResearchRequest::Result {
                    job_id: job.id.clone(),
                    cursor: None,
                    limit: 1,
                    view,
                })
                .await
                .unwrap();
            assert_eq!(page["result_id"], artifact);
            assert_eq!(page["summary"], original["summary"]);
            assert_eq!(page["integrity"]["artifact_checksum_verified"], true);
            assert_eq!(page["integrity"]["profile_statistics_verified"], true);
            assert_eq!(page["integrity"]["semantic_reexecution_verified"], false);
            assert_eq!(page["trading_authority"], false);
        }
        for (view, cursor, reason) in [
            (ResearchResultView::Trades, None, "INVALID_RESULT_VIEW"),
            (
                ResearchResultView::Summary,
                Some("case:0".to_owned()),
                "INVALID_CURSOR",
            ),
        ] {
            assert_eq!(
                service
                    .research(ResearchRequest::Result {
                        job_id: job.id.clone(),
                        cursor,
                        limit: 1,
                        view,
                    })
                    .await
                    .unwrap_err(),
                reason
            );
        }
        drop(service);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn benchmark_refuses_forged_statistics_and_false_memory_claims() {
        let mut root = fixture();
        root.summary.profiles[0].p95_ms = 1.0;
        assert_eq!(root.validate().unwrap_err(), BAD);
        let mut root = fixture();
        root.summary.profiles[0].raw_ms.pop();
        assert_eq!(root.validate().unwrap_err(), BAD);
        let mut root = fixture();
        root.summary.profiles_not_evaluated.clear();
        assert_eq!(root.validate().unwrap_err(), BAD);
        let mut root = fixture();
        root.summary
            .process_memory_observation
            .hard_process_rss_limit_enforced = true;
        assert_eq!(root.validate().unwrap_err(), BAD);
        let mut root = fixture();
        root.summary.median_speedup_4_vs_1 = Some(8.0);
        assert_eq!(root.validate().unwrap_err(), BAD);
        let mut root = fixture();
        root.summary.full_k9_slo_status = "PASS".into();
        assert_eq!(root.validate().unwrap_err(), BAD);
    }
}
