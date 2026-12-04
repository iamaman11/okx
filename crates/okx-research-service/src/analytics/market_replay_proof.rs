//! Re-execute a bounded, source-complete Market row from the immutable input
//! pages. This is a separate read of persisted evidence, not a second pass
//! over the in-memory Loaded values used for the original calculation.
use super::*;
use okx_analysis::query_plan::Source;

// Re-execution is optional evidence, never an unbudgeted second research job.
// The public 1M-bar limit remains unchanged; larger results retain verified
// source pages but explicitly do not claim independent metric re-execution.
pub(super) const MAX_REEXECUTION_OBSERVATIONS: u64 = 65_536;

pub(super) fn semantic_row_hash(row: &MarketRow) -> Result<ArtifactId, String> {
    let hash = okx_research::canonical_sha256(&("okx.market.composition-semantic-row/v2", row))
        .map_err(|error| error.to_string())?;
    ArtifactId::try_from(hash.as_str()).map_err(|error| error.to_string())
}

fn not_verified(reason: ReexecutionReason) -> MetricReexecution {
    MetricReexecution::NotVerified {
        schema: MetricProofSchema::V2,
        reason,
        max_observations: MAX_REEXECUTION_OBSERVATIONS,
    }
}

fn load_pages<T: DeserializeOwned>(
    store: &ResearchArtifactStore,
    capture: &SourceCapture,
    cancel: &super::super::cpu_executor::Cancel,
) -> Result<Vec<T>, String> {
    let invalid = || "COMPOSITION_SOURCE_REEXECUTION_MISMATCH".to_owned();
    let manifest_id = capture.artifact().ok_or_else(invalid)?;
    let (manifest, _) =
        read_normalized_source(store, manifest_id.as_str()).map_err(|_| invalid())?;
    if manifest.schema != NormalizedSourceSchema::V2
        || capture.hash() != &manifest.capture_hash
        || capture.kind() != manifest.source
        || capture.count() != manifest.observed_points
        || manifest.observed_points as u64 > MAX_REEXECUTION_OBSERVATIONS
    {
        return Err(invalid());
    }
    let expected = manifest.observed_points;
    let mut restored = Vec::with_capacity(expected);
    for (index, id) in manifest.chunks.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("CANCELLED".into());
        }
        let bytes = store
            .read_evidence_bounded(id, MARKET_SOURCE_MAX_ARTIFACT_BYTES)
            .map_err(|_| invalid())?;
        let mut page: Vec<T> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if page.is_empty()
            || page.len() > MARKET_SOURCE_EVIDENCE_CHUNK
            || (index + 1 < manifest.chunks.len() && page.len() != MARKET_SOURCE_EVIDENCE_CHUNK)
        {
            return Err(invalid());
        }
        restored.append(&mut page);
        if restored.len() > expected {
            return Err(invalid());
        }
    }
    if restored.len() != expected {
        return Err(invalid());
    }
    Ok(restored)
}

pub(super) fn verify_metrics(
    store: &ResearchArtifactStore,
    linked: &MarketRow,
    integrity: &SourceIntegrity,
    request: &MarketRequest,
    plan: &okx_analysis::query_plan::QueryPlan,
    need_candles: bool,
    cancel: &super::super::cpu_executor::Cancel,
) -> Result<MetricReexecution, String> {
    if integrity.quality == SourceIntegrityQuality::PartialLegacySourceBindings {
        return Ok(not_verified(
            ReexecutionReason::LegacySourcePortBindingUnverified,
        ));
    }
    if integrity.quality != SourceIntegrityQuality::VerifiedNormalizedSources {
        return Ok(not_verified(ReexecutionReason::SourceUnavailable));
    }
    if plan.sources.contains(&Source::Ticker) {
        return Ok(not_verified(ReexecutionReason::UnpersistedTickerSnapshot));
    }
    if request
        .fields
        .iter()
        .any(|field| field == "pearson_correlation")
    {
        return Ok(not_verified(ReexecutionReason::UnpersistedCorrelationPeer));
    }

    let required = [
        (Source::Candles, NormalizedSourceKind::Candles),
        (Source::OpenInterest, NormalizedSourceKind::OpenInterest),
        (Source::Funding, NormalizedSourceKind::FundingRate),
    ];
    let mut total = 0u64;
    for (kind, name) in required {
        if !plan.sources.contains(&kind) {
            continue;
        }
        let Some(capture) = linked.capture(name) else {
            return Ok(not_verified(ReexecutionReason::UnpersistedSourceInput));
        };
        if capture.artifact().is_none() {
            return Ok(not_verified(ReexecutionReason::UnpersistedSourceInput));
        }
        let observed = integrity
            .verified_sources
            .iter()
            .find(|source| source.source == name)
            .filter(|source| {
                &source.capture_hash == capture.hash()
                    && source.observed_points == capture.count()
                    && source.source_port_bindings_verified
            })
            .map(|source| source.observed_points as u64)
            .ok_or("COMPOSITION_SOURCE_REEXECUTION_MISMATCH")?;
        total = total
            .checked_add(observed)
            .ok_or("COMPOSITION_SOURCE_REEXECUTION_MISMATCH")?;
    }
    if total > MAX_REEXECUTION_OBSERVATIONS {
        return Ok(not_verified(
            ReexecutionReason::ReexecutionObservationBudgetExceeded,
        ));
    }
    if cancel.load(Ordering::Acquire) {
        return Err("CANCELLED".into());
    }
    let capture = |kind| {
        linked
            .capture(kind)
            .ok_or("COMPOSITION_SOURCE_REEXECUTION_MISMATCH")
    };
    let bars = if need_candles {
        Arc::new(load_pages::<Bar>(
            store,
            capture(NormalizedSourceKind::Candles)?,
            cancel,
        )?)
    } else {
        Arc::new(Vec::new())
    };
    let oi = if plan.sources.contains(&Source::OpenInterest) {
        Some(Ok(load_pages::<(u64, f64)>(
            store,
            capture(NormalizedSourceKind::OpenInterest)?,
            cancel,
        )?))
    } else {
        None
    };
    let funding = if plan.sources.contains(&Source::Funding) {
        Some(Ok(load_pages::<(u64, f64)>(
            store,
            capture(NormalizedSourceKind::FundingRate)?,
            cancel,
        )?))
    } else {
        None
    };
    let restored = Loaded {
        instrument: linked.instrument.clone(),
        bars: Ok(bars),
        ticker: None,
        oi,
        funding,
        // Excluded unclosed bars are source adapter metadata, not venue observations.
        excluded: linked.unclosed_candles_excluded,
    };
    let replayed = compute_market_row(restored, request, None, plan, need_candles)?;
    let recorded = linked.clone().semantic_row();
    if replayed != recorded {
        return Err("COMPOSITION_SOURCE_REEXECUTION_MISMATCH".into());
    }
    // V2 commits to the typed row encoding, not the retired dynamic JSON map.
    let hash = semantic_row_hash(&replayed)?;
    Ok(MetricReexecution::VerifiedReexecution {
        schema: MetricProofSchema::V2,
        semantic_row_hash: hash,
        observations_rehydrated: total,
        max_observations: MAX_REEXECUTION_OBSERVATIONS,
        input: ReplayInputKind::IndependentlyReloadedVerifiedPages,
        excluded_unclosed_count: ExcludedBarBasis::RecordedSourceAdapterMetadata,
        historical_publication_time_verified: false,
    })
}

#[cfg(test)]
pub(super) fn verify_persisted_market_metrics(
    store: &ResearchArtifactStore,
    linked: &Value,
    request: &MarketRequest,
    plan: &okx_analysis::query_plan::QueryPlan,
    need_candles: bool,
    cancel: &super::super::cpu_executor::Cancel,
) -> Result<Value, String> {
    let row: MarketRow = serde_json::from_value(linked.clone())
        .map_err(|_| "COMPOSITION_SOURCE_REEXECUTION_MISMATCH")?;
    let integrity = row
        .source_integrity
        .as_ref()
        .ok_or("COMPOSITION_SOURCE_REEXECUTION_MISMATCH")?;
    serde_json::to_value(verify_metrics(
        store,
        &row,
        integrity,
        request,
        plan,
        need_candles,
        cancel,
    )?)
    .map_err(|e| e.to_string())
}
