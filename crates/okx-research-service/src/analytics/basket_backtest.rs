//! One counterfactual same-quote SPOT basket on immutable native candles.
//! Reuse the causal compiler, the Decimal ledger and ordinary job ownership.
use super::{cursor, multivariate, pair_sources::PinnedPortEvidence, pinned_dataset, result, *};
use okx_research::portfolio_replay::{
    BASKET_REPLAY_VERSION, BasketAssetRules, BasketReplayEquity, BasketReplayResult,
    BasketReplayRules, BasketReplaySummary, BasketTargetExposure, PortfolioReplayTrade,
    replay_basket,
};
use okx_strategy_core::query_plan::CompositionRevisions;
use okx_strategy_core::target_exposure::CheckedBasketAllocation;
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "okx.research.basket-result/v1";
const INVALID: &str = "BASKET_RESULT_MANIFEST_INVALID";
const QUALITY: &str = "counterfactual_closed_bar_only_publication_time_unverified";
const PAGE_CAPACITY: usize = 100;

pub(super) fn capabilities() -> Value {
    json!({
        "action":"basket_backtest","mcp_tool":"research.basket_backtest",
        "version":BASKET_STUDY_VERSION,"result_schema":SCHEMA,
        "product":"spot","max_assets":MAX_MULTIVARIATE_PORTS,"max_bars":MAX_BASKET_BARS,
        "data_mode":"counterfactual","validation":"fixed_chronological_train_holdout_fresh_capital",
        "allocation":"native_causal_boolean_event_weights_bps",
        "baselines":["cash","equal_weight_buy_hold"],
        "result_views":["summary","export"],
        "historical_publication_verified":false,"trading_authority":false,
    })
}

fn expected(port: &JointPinnedPort) -> pinned_dataset::PinnedExpected<'_> {
    pinned_dataset::PinnedExpected {
        instrument: &port.instrument,
        timeframe_ms: port.timeframe_ms,
        start_ms: port.start_ms,
        end_ms: port.end_ms,
    }
}

pub(super) fn preflight(
    store: &ResearchArtifactStore,
    study: &BasketStudySpec,
) -> Result<(), String> {
    let count = study.validate()?;
    CheckedBasketAllocation::compile(study)?;
    for asset in &study.assets {
        let metadata = pinned_dataset::verify_pinned_graph_dataset(
            store,
            &asset.dataset.artifact_id,
            &expected(&asset.dataset),
            MAX_BASKET_BARS as usize,
        )?;
        if metadata.bar_count as u64 != count
            || metadata.economic_basis.quote_currency() != study.capital.currency
        {
            return Err("BASKET_PINNED_SOURCE_MISMATCH".into());
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Train,
    Holdout,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PhaseSummary {
    phase: Phase,
    score_start: usize,
    score_end: usize,
    summary: BasketReplaySummary,
    replay_hash: String,
    buy_hold: BasketReplaySummary,
    buy_hold_hash: String,
    cash_baseline_nav_exact: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Row {
    PhaseSummary {
        value: Box<PhaseSummary>,
    },
    Decision {
        closed_ms: u64,
        target: BasketTargetExposureV1,
    },
    Equity {
        phase: Phase,
        value: BasketReplayEquity,
    },
    Trade {
        phase: Phase,
        value: PortfolioReplayTrade,
    },
}

#[derive(Debug, PartialEq)]
struct Evaluation {
    sources: Vec<PinnedPortEvidence>,
    phases: Vec<PhaseSummary>,
    rows: Vec<Row>,
}

fn ledger_target(target: &BasketTargetExposureV1) -> BasketTargetExposure {
    match target {
        BasketTargetExposureV1::SetWeights { weights_bps } => BasketTargetExposure::SetWeights {
            weights_bps: weights_bps.clone(),
        },
        BasketTargetExposureV1::Unknown { reason } => BasketTargetExposure::Unknown {
            reason: reason.clone(),
        },
    }
}

fn evaluate(
    store: &ResearchArtifactStore,
    study: &BasketStudySpec,
    cancelled: impl Fn() -> bool,
) -> Result<Evaluation, String> {
    let count = study.validate()? as usize;
    let checked = CheckedBasketAllocation::compile(study)?;
    let mut sources = Vec::with_capacity(study.assets.len());
    let mut datasets = Vec::with_capacity(study.assets.len());
    let mut closed = Vec::with_capacity(study.assets.len());
    for asset in &study.assets {
        if cancelled() {
            return Err("CANCELLED".into());
        }
        let port = &asset.dataset;
        let dataset = pinned_dataset::load_pinned_graph_dataset(
            store,
            &port.artifact_id,
            &expected(port),
            MAX_BASKET_BARS as usize,
        )?;
        if dataset.bars.len() != count
            || dataset.metadata.economic_basis.quote_currency() != study.capital.currency
        {
            return Err("BASKET_PINNED_SOURCE_MISMATCH".into());
        }
        sources.push(PinnedPortEvidence::new(port, &dataset)?);
        closed.push(super::portfolio_backtest::checked_closed_bars(
            &dataset.bars,
        )?);
        datasets.push(dataset);
    }
    let closed_refs = closed.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let targets = checked.evaluate(&closed_refs, &cancelled)?;
    let decisions = targets.iter().map(ledger_target).collect::<Vec<_>>();
    let bars = datasets
        .iter()
        .map(|dataset| dataset.bars.as_slice())
        .collect::<Vec<_>>();
    let first = &study.assets[0].dataset;
    let split = ((study.train_end_closed_ms - first.start_ms) / first.timeframe_ms) as usize;
    let rules = BasketReplayRules {
        initial_cash_quote: study.capital.amount.clone(),
        assets: study
            .assets
            .iter()
            .map(|asset| BasketAssetRules {
                lot_size: asset.lot_size.clone(),
                min_notional_quote: asset.min_notional_quote.clone(),
            })
            .collect(),
    };
    // Same initial capital, native data, fees, next-open sizing and rules.
    // Equal weights are rounded down to bps; remainder stays in cash.
    // Unchanged targets do not trigger hidden subsequent rebalancing.
    let equal = BasketTargetExposure::SetWeights {
        weights_bps: vec![10_000 / study.assets.len() as u16; study.assets.len()],
    };
    let buy_hold = vec![equal; count];
    let replay = |targets: &[BasketTargetExposure], start, end| {
        replay_basket(
            &bars,
            targets,
            &rules,
            study.costs.taker_fee_bps,
            study.costs.slippage_bps,
            first.timeframe_ms,
            start,
            end,
            &cancelled,
        )
    };
    let mut phases = Vec::with_capacity(2);
    let mut scored = Vec::with_capacity(2);
    for (phase, start, end) in [(Phase::Train, 1, split), (Phase::Holdout, split, count)] {
        let actual = replay(&decisions, start, end)?;
        let baseline = replay(&buy_hold, start, end)?;
        phases.push(PhaseSummary {
            phase,
            score_start: start,
            score_end: end,
            summary: actual.summary.clone(),
            replay_hash: actual.hash.clone(),
            buy_hold: baseline.summary,
            buy_hold_hash: baseline.hash,
            cash_baseline_nav_exact: actual.summary.initial_nav_exact.clone(),
        });
        scored.push((phase, actual));
    }
    let mut rows = phases
        .iter()
        .cloned()
        .map(|value| Row::PhaseSummary {
            value: Box::new(value),
        })
        .collect::<Vec<_>>();
    for (index, target) in targets.into_iter().enumerate() {
        rows.push(Row::Decision {
            closed_ms: first.start_ms + (index as u64 + 1) * first.timeframe_ms,
            target,
        });
    }
    for (phase, actual) in scored {
        let BasketReplayResult { equity, trades, .. } = actual;
        rows.extend(equity.into_iter().map(|value| Row::Equity { phase, value }));
        rows.extend(trades.into_iter().map(|value| Row::Trade { phase, value }));
    }
    if cancelled() {
        return Err("CANCELLED".into());
    }
    Ok(Evaluation {
        sources,
        phases,
        rows,
    })
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BasketRoot {
    kind: String,
    schema: String,
    code_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_revisions: Option<CompositionRevisions>,
    quality: String,
    study: BasketStudySpec,
    sources: Vec<PinnedPortEvidence>,
    phases: Vec<PhaseSummary>,
    row_pages: Vec<ArtifactId>,
    total_rows: usize,
}

impl BasketRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        let count = self.study.validate()? as usize;
        CheckedBasketAllocation::compile(&self.study)?;
        let first = &self.study.assets[0].dataset;
        let split =
            ((self.study.train_end_closed_ms - first.start_ms) / first.timeframe_ms) as usize;
        let assets = self.study.assets.len();
        if self.kind != "basket_backtest"
            || self.schema != SCHEMA
            || self.code_version != BASKET_REPLAY_VERSION
            || self.quality != QUALITY
            || self.sources.len() != assets
            || self.phases.len() != 2
            || self.row_pages.len() != self.total_rows.div_ceil(PAGE_CAPACITY)
        {
            return Err(INVALID.into());
        }
        for (source, asset) in self.sources.iter().zip(&self.study.assets) {
            let port = &asset.dataset;
            if source.instrument != port.instrument
                || source.timeframe_ms != port.timeframe_ms
                || source.start_ms != port.start_ms
                || source.end_ms != port.end_ms
                || source.dataset_artifact.as_str() != port.artifact_id
                || source.economic_basis.quote_currency() != self.study.capital.currency
            {
                return Err(INVALID.into());
            }
        }
        let mut total = 2 + count;
        for (phase, (expected, start, end)) in self
            .phases
            .iter()
            .zip([(Phase::Train, 1, split), (Phase::Holdout, split, count)])
        {
            if phase.phase != expected
                || phase.score_start != start
                || phase.score_end != end
                || phase.summary.final_base_exact.len() != assets
                || phase.buy_hold.final_base_exact.len() != assets
                || phase.summary.trades > (end - start) * assets
                || phase.buy_hold.trades > assets
                || phase.summary.initial_nav_exact != phase.buy_hold.initial_nav_exact
                || phase.summary.initial_nav_exact != phase.cash_baseline_nav_exact
                || !valid_digest(&phase.replay_hash)
                || !valid_digest(&phase.buy_hold_hash)
            {
                return Err(INVALID.into());
            }
            total += end - start + phase.summary.trades;
        }
        if self.total_rows != total {
            return Err(INVALID.into());
        }
        Ok(())
    }
}

fn valid_digest(value: &str) -> bool {
    let hex = value.strip_prefix("sha256:").unwrap_or(value);
    hex.len() == 64
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl AnalyticsService {
    pub(super) async fn execute_basket_backtest(
        &self,
        request: ResearchRequest,
        cancel: Arc<cpu_executor::Cancel>,
    ) -> Result<String, String> {
        request.validate_basket_backtest()?;
        let ResearchRequest::BasketBacktest { study, .. } = request else {
            return Err("BASKET_REQUEST_KIND_MISMATCH".into());
        };
        let store = self.artifacts.clone();
        self.cpu
            .run(cancel, move |cancel| {
                let cancelled = || cancel.load(Ordering::Acquire);
                let evaluated = evaluate(&store, &study, cancelled)?;
                let mut row_pages = Vec::new();
                for page in evaluated.rows.chunks(PAGE_CAPACITY) {
                    if cancelled() {
                        return Err("CANCELLED".into());
                    }
                    let (id, _) = store
                        .publish_evidence(&page)
                        .map_err(|error| error.to_string())?;
                    row_pages.push(ArtifactId::try_from(id).map_err(|error| error.to_string())?);
                }
                let root = BasketRoot {
                    kind: "basket_backtest".into(),
                    schema: SCHEMA.into(),
                    code_version: BASKET_REPLAY_VERSION.into(),
                    operation_revisions: Some(CompositionRevisions::capture(
                        study.assets.iter().map(|asset| &asset.graph),
                    )),
                    quality: QUALITY.into(),
                    study: *study,
                    sources: evaluated.sources,
                    phases: evaluated.phases,
                    row_pages,
                    total_rows: evaluated.rows.len(),
                };
                root.validate()?;
                if cancelled() {
                    return Err("CANCELLED".into());
                }
                Ok(store
                    .publish_evidence(&root)
                    .map_err(|error| error.to_string())?
                    .0)
            })
            .await
    }
}

fn recipe(root: &BasketRoot) -> Vec<Value> {
    let mut rows = vec![json!({
        "kind":"recipe","version":root.study.version,"capital":root.study.capital,
        "costs":root.study.costs,"train_end_closed_ms":root.study.train_end_closed_ms
    })];
    for (index, (asset, evidence)) in root.study.assets.iter().zip(&root.sources).enumerate() {
        rows.push(json!({
            "kind":"asset","asset_index":index,"source":evidence,"weights":asset.weights,
            "lot_size":asset.lot_size,"min_notional_quote":asset.min_notional_quote,
            "graph_version":asset.graph.version,"result_steps":asset.graph.result_steps
        }));
        for (step_index, step) in asset.graph.steps.iter().enumerate() {
            rows.push(
                json!({"kind":"step","asset_index":index,"step_index":step_index,"step":step}),
            );
        }
    }
    rows
}

#[allow(clippy::too_many_arguments)]
pub(super) fn project(
    store: &ResearchArtifactStore,
    job_id: &str,
    root_id: &str,
    leaf_id: &str,
    expires_at_ms: Option<u64>,
    root: &BasketRoot,
    cursor: Option<&cursor::Cursor>,
    limit: u16,
    view: ResearchResultView,
    signing_key: &[u8],
) -> Result<Value, String> {
    let offset = cursor.map_or(0, |token| token.offset);
    if limit == 0 {
        return Err("INVALID_RESULT_LIMIT".into());
    }
    let mut header = json!({
        "schema":SCHEMA,"job_id":job_id,"result_id":root_id,"expires_at_ms":expires_at_ms,
        "quality":root.quality,"capital":root.study.capital,
        "instruments":root.sources.iter().map(|source| &source.instrument).collect::<Vec<_>>(),
        "train_end_closed_ms":root.study.train_end_closed_ms,
        "historical_publication_verified":false,"trading_authority":false,
    });
    let (rows, total) = match view {
        ResearchResultView::Summary => {
            let rows: Vec<Row> = result::read_page_window(
                store,
                &root.row_pages,
                root.total_rows,
                PAGE_CAPACITY,
                offset,
                limit,
                cursor.is_some(),
            )?;
            header["view"] = json!("summary");
            let rows = rows
                .into_iter()
                .map(|row| serde_json::to_value(row).map_err(|error| error.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            (rows, root.total_rows)
        }
        ResearchResultView::Export => {
            CompositionRevisions::require(
                root.operation_revisions.as_ref(),
                root.study.assets.iter().map(|asset| &asset.graph),
            )?;
            let steps = recipe(root);
            if offset >= steps.len() {
                return Err("RESULT_CURSOR_OUT_OF_RANGE".into());
            }
            let replayed = evaluate(store, &root.study, || false)?;
            if replayed.sources != root.sources
                || replayed.phases != root.phases
                || replayed.rows.len() != root.total_rows
            {
                return Err("BASKET_REEXECUTION_MISMATCH".into());
            }
            for (index, id) in root.row_pages.iter().enumerate() {
                let page: Vec<Row> = result::read_bounded_evidence(store, id)?;
                let start = index * PAGE_CAPACITY;
                let end = (start + PAGE_CAPACITY).min(replayed.rows.len());
                if page.as_slice() != &replayed.rows[start..end] {
                    return Err("BASKET_REEXECUTION_MISMATCH".into());
                }
            }
            header["schema"] = json!("okx.research.basket-export/v1");
            header["view"] = json!("export");
            header["operation_revisions"] = json!(root.operation_revisions);
            header["integrity"] = json!({
                "source_checksums_verified":true,"row_checksums_verified":true,
                "operation_revisions_verified":true,"semantic_reexecution_verified":true,"historical_publication_verified":false,
            });
            let total = steps.len();
            (
                steps
                    .into_iter()
                    .skip(offset)
                    .take(limit as usize)
                    .collect(),
                total,
            )
        }
        _ => return Err("BASKET_RESULT_VIEW_UNSUPPORTED".into()),
    };
    multivariate::bounded_page(
        header,
        rows,
        total,
        offset,
        job_id,
        root_id,
        leaf_id,
        view,
        signing_key,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::independent_source::test_support::RecordedGet;

    #[tokio::test]
    async fn three_pinned_assets_use_one_durable_job_and_exact_replay() {
        let transport = RecordedGet::new(vec![]);
        let (root, service) = artifact_job_fixtures::service_with_source(transport.client());
        let prices = (0..60).map(|i| 100.0 + f64::from(i)).collect::<Vec<_>>();
        let bars = super::super::joint_graph_tests::candles(&prices, 60_000);
        let graph = json!({
            "version":"okx.market.composition/v1",
            "steps":[{"id":"ret","op":"returns_series","input":"close"},
                {"id":"event","op":"greater_than","input":"ret","threshold":0.0}],
            "result_steps":["event"]
        });
        let ports = ["BTC-USDT", "ETH-USDT", "SOL-USDT"]
            .iter()
            .map(|instrument| {
                super::super::joint_graph_tests::publish(&service, instrument, 60_000, &bars).0
            })
            .collect::<Vec<_>>();
        let assets = ports
            .iter()
            .map(|port| {
                json!({
                    "dataset":port,"graph":graph,"weights":{"on_true_bps":3000,"on_false_bps":0},
                    "lot_size":"1","min_notional_quote":"1"
                })
            })
            .collect::<Vec<_>>();
        let decoded: ResearchRequest = serde_json::from_value(json!({
            "action":"basket_backtest","idempotency_key":"basket-native-fixture",
            "data_mode":"counterfactual","study":{"version":BASKET_STUDY_VERSION,
                "capital":{"currency":"USDT","amount":"12000"},"assets":assets,
                "train_end_closed_ms":1800000,
                "costs":{"maker_fee_bps":0,"taker_fee_bps":0,"slippage_bps":0,
                    "funding_mode":"zero_assumption"}}
        }))
        .unwrap();
        assert!(decoded.valid());
        let (job, artifact) =
            super::super::joint_graph_tests::completed(&service, decoded.clone()).await;
        let first = service
            .research(ResearchRequest::Result {
                job_id: job.clone(),
                cursor: None,
                limit: 2,
                view: ResearchResultView::Summary,
            })
            .await
            .unwrap();
        assert_eq!(first["rows"][0]["value"]["phase"], "train");
        assert_eq!(first["rows"][1]["value"]["phase"], "holdout");
        assert_eq!(
            first["rows"][0]["value"]["summary"]["initial_nav_exact"],
            "12000"
        );
        assert_eq!(
            first["rows"][1]["value"]["summary"]["initial_nav_exact"],
            "12000"
        );
        let mut count = 2;
        let mut cursor = first["next_cursor"].as_str().map(str::to_owned);
        while let Some(token) = cursor {
            let page = service
                .research(ResearchRequest::Result {
                    job_id: job.clone(),
                    cursor: Some(token),
                    limit: 50,
                    view: ResearchResultView::Summary,
                })
                .await
                .unwrap();
            count += page["returned_rows"].as_u64().unwrap();
            cursor = page["next_cursor"].as_str().map(str::to_owned);
        }
        assert_eq!(count, first["total_rows"].as_u64().unwrap());
        let export = service
            .research(ResearchRequest::Result {
                job_id: job,
                cursor: None,
                limit: 1,
                view: ResearchResultView::Export,
            })
            .await
            .unwrap();
        assert_eq!(export["integrity"]["semantic_reexecution_verified"], true);
        let mut referenced = std::collections::BTreeSet::new();
        service.artifact_graph(&artifact, &mut referenced).unwrap();
        for port in &ports {
            assert!(referenced.contains(&port.artifact_id));
        }
        let (_, repeated) = super::super::joint_graph_tests::completed(&service, decoded).await;
        assert_eq!(artifact, repeated);
        assert!(transport.routes.lock().unwrap().is_empty());
        drop(service);
        std::fs::remove_dir_all(root).unwrap();
    }
}
