# Adding a typed Research operation

This guide implements [#537](https://github.com/iamaman11/okx/issues/537) and [#684](https://github.com/iamaman11/okx/issues/684). It is not a second catalog or roadmap.

Research owns pure strategy mathematics. Engine owns live trading decisions, the financial SQLite writer and risk. CONTROL owns installation and process lifecycle. Edge owns authentication and strict request projection. An operation must not transfer execution or financial authority between owners.

## One existing path

1. Declare the versioned wire ID in `okx-research-protocol/src/strategy_contract.rs::SeriesOp` and the finite `SeriesOp::ALL` list.
2. Extend the **existing** `okx-strategy-core/src/query_plan.rs::series_operation_contract` with input/output units, parameter rules, warmup, null behavior, cost, causal status and supported graph routes. `CheckedComposition::compile` checks the actual upstream units and dependency order **before** source I/O.
3. Implement one pure numerical rule using the existing `query_plan` batch and `stream` incremental evaluators. Share the numerical primitive when the same formula already exists. Never add another evaluator, registry, executor or job store.
4. Extend the strict MCP schema in `cloudflare/okx-mcp/src/execution_tools.ts`. The Native contract remains the admission authority; Worker validation is a bounded, early rejection, not a mathematical executor.
5. Verify Rust descriptor/catalog parity, independent mathematical oracles, batch/stream agreement, missing-data behavior, future-tail invariance, MCP positive/negative validation and exact refusal reason.

## Examples

`scale_series(input=stddev, factor=2)` uses a **dimensionless** finite factor and preserves the input unit. `add_series(mean, twice_stddev)` accepts only matching numeric units; `Price + Ratio` fails compilation. `ema_series(close, period=9)` and `ema_series(close, period=21)` are separate stateful nodes. EMA seeds from the first closed value, withholds output until the full period and restarts warmup on a missing sample; its recurrence is shared with the registered Research EMA kernel.

The contract version of `add_series`, `subtract_series` and `divide_series` is `2` for same-unit algebra. The existing `okx.market.composition/v1` request shape is unchanged. Subtraction preserves the unit and division produces Ratio. The compiler tests every pair of the eight causal/noncausal series units for each of the three operations; only identical numeric units are admitted. New operators start at contract version `1`.

## LogReturnsSeries v1

`log_returns_series` computes the natural logarithmic change between two adjacent positive closed observations of Price, Contracts or NativeVolume. It yields dimensionless Ratio, never an economic conversion. The first observation, a missing endpoint or a nonpositive endpoint yields null with the existing warmup/source/domain diagnostic. There is no gap bridging, future read, new parameter or separate execution route. Near-equal levels use `ln_1p` on their relative difference; widely separated positive levels use the difference of natural logarithms to avoid overflow or underflow of their quotient. Batch and stream call the same pure rule. A bounded N-bar cumulative log return is expressible with the existing `rolling_mean(period=N)` followed by `scale_series(factor=N)`, without a new summation operator or state model.

## RollingBeta v1

`rolling_beta(input=response, other=predictor, period=N)` uses two dimensionless Ratio series over 30–1000 complete, exact-index adjacent observations. The output is the OLS slope with intercept, `centered_cross_product / centered_predictor_sum_of_squares`, in Coefficient units. The right operand is the predictor. A constant predictor, missing pair, warmup or nonfinite result yields null; a constant response with positive predictor variance yields zero. Batch and stream reuse the existing centered bivariate moments, bounded rolling state and periodic rebase. The output includes the current closed bar: it is descriptive fitted slope, not an out-of-sample forecast or trading authority. A graph may explicitly lag the output to use an earlier window. This does not certify external source publication times or price cointegration.

## Composable logic (P0-C)

`not(Boolean)` inverts a known condition and keeps unknown unknown. `if_else(input=true_arm, other=false_arm, when=Boolean)` requires two branches with exactly the same causal unit; a missing *unused* arm does not invalidate the selected result or its null-cause trace. **This is value selection, not lazy source admission**: both graph branches are reachable and may be computed or require source reads even when one is not selected. `rolling_min(Boolean, period=N)` already expresses N consecutive true closed bars, so it is not a separate operator. Its strict complete window returns unknown until warmup ends and whenever any input in the window is missing. `rolling_max(Boolean,N)` similarly expresses any true observation in a fully known window. Their wider Boolean contracts are version `2`.

`rising_edge(Boolean)` converts a level into an event; `cooldown(Event, period=N)` permits events at least N observed closed bars apart. An unknown event remains unknown and resets the gate. The original `and`/`or` keep their v1 strict-null semantics (one unknown operand yields unknown); changing this truth table would require an explicitly versioned wire contract. Timestamp monotonicity alone does not prove that every expected time slot was observed: the graph never invents missing bars.

## RollingQuantile v1 — bounded causal order statistics

`rolling_quantile(input=close, period=N, quantile_bps=B)` is a new **pure, unit-preserving** numeric-series operator in the existing `okx.market.composition/v1` wire format: `2 <= N <= 1000`, integer `0 <= B <= 10000`. Both `period` and `quantile_bps` are mandatory for this operation, and `quantile_bps` is forbidden on other operations. Each output requires a full window of `N` observed **closed**, finite samples; an unknown value within that window or a nonfinite input yields null until another complete window exists. The operator itself does not independently prove calendar-contiguous timestamps: source/native-grid gap checks own that question. No future bars, publication time assertions or cross-source alignment are inferred.

The deterministic definition is linear **Type-7** interpolation: sort the `N` observations in ascending order, set `r=(N-1)×B/10000`, and interpolate between sorted indices `floor(r)` and `ceil(r)` using fractional weight `r-floor(r)`. In particular `B=0` is the minimum, `B=10000` is the maximum, and `B=5000` is the median: for an even `N`, the midpoint of the two central observations. For `[7,1,5,3]`, Q25=`2.5`, Q50=`4`, Q75=`5.5`, so an interquartile-range graph uses `subtract_series(Q75,Q25)` to obtain `IQR=3` in the original price unit. `divide_series(Q75,Q25)` yields the dimensionless ratio `2.2`. Both operation contracts are version 2: numeric inputs must have the same unit (Price, Ratio, Contracts, NativeVolume or Coefficient); subtraction preserves that unit, while division yields Ratio. Missing observations, nonfinite results and zero denominators remain unavailable. Boolean, Event, OutcomeRatio and mixed units are rejected before source reads. These operations apply within the existing native graph source scope, not across unproven currency or instrument bases. This is a descriptive rolling order statistic, **not** statistical significance, confidence, a trading signal or proof of future predictive value.

Research-only pinned `graph_grid` can override an existing quantile node with a typed `{"kind":"quantile_bps","value":7500}` parameter (or its period), retaining the original graph identity and its common train-only selection policy. Quantile semantics are included in variant deduplication. Compilation and execution charge `O(period)` per evaluated bar to the existing bounded work accounting, with a hard cap of **64,000,000 declared work units**; the usual graph cell/source budgets still apply. No new MCP tool, durable job type, Worker, Engine computation, financial permissions or live strategy registration is introduced. A quantile-derived OOS metric remains descriptive and must not be upgraded to significance or trading authority.

## Pointwise mathematical operations v1

- `multiply_series(input, other)`: left numeric series (Price, Ratio, Contracts, NativeVolume or Coefficient) multiplied by a right **Ratio** series; output preserves the left dimension. Operand order is explicit. Price times Price and unresolved products of native units are rejected, not silently relabelled.
- `abs_series`: magnitude in the original numeric dimension. `sign_series`: Coefficient −1, 0 or +1, including zero for either signed zero.
- `log_series`, `exp_series`, `sqrt_series`: Ratio in, Ratio out; natural logarithm requires positive input, square root nonnegative input. Nulls propagate. Log/sqrt domain errors are distinguished from finite arithmetic overflow. Exponential underflow to finite zero follows IEEE floating-point semantics.
- Every operation is pure and causal, with no arbitrary factor/threshold/window fields. Batch and stream call the same pointwise kernel. Exact-money ledger arithmetic is unchanged.

## Window sum and Wilder smoothing v1

`rolling_sum` reuses the bounded compensated rolling mean state, multiplied by the declared period; it preserves the numeric input dimension and requires a complete inclusive window. Nonfinite sums are unavailable, not saturated. `wilder_series` seeds with the arithmetic mean of the first period consecutive finite observations, then applies alpha=1/period. A gap resets the seed; the recurrence has constant memory and work per bar. Both accept periods 1..1000 and the same numeric dimensions as rolling_mean. The existing first-value-seeded EMA contract is unchanged. No new scalar indicator, scheduler or replay interpreter.

## Independent event study foundation

The pure `CheckedEventStudy` compiles one causal Boolean/Event projection
through the existing QueryPlan and CausalGraphStream on an exact closed
OHLCV grid. The protocol's `EventStudySpec` contains only the graph and
future endpoint horizon; it has no signal target or execution economics.
Future return labels use the same finite positive-endpoint return kernel
as existing graph labels. Event, non-event and all-known-condition
baseline cohorts use identical horizon and availability semantics. Unknown
conditions are excluded from all denominators; unconfirmed tails, missing
endpoints and nonfinite returns are counted separately. Positive frequency
uses confirmed outcomes as denominator. Quantiles reuse the Type-7
interpolation; no independence, confidence or predictive claim is made.
The numerical oracle and prefix invariance tests operate directly on raw
prices, not technical indicators. The native `research.event_study` request
uses one existing pinned SPOT dataset port, the ordinary Jobs/ResourceGate
and CPU executor, a typed immutable summary and paginated observations.
Source SHA trees are verified before durable admission and again during
execution. Summary pages use existing authenticated cursors; export
recomputes the summary and every observation on the verified input and
checks the retained row pages. No historical-publication, significance,
trading or execution claims are made. Edge exposes the strict typed action
and capability descriptor through the existing Research tool; CI/live
acceptance remains separate.

## Catalogue transport

The finite read-only `market.capabilities` and `research.capabilities` catalogues (including existing Research sections) use the existing 64 KiB UTF-8 native Edge frame ceiling. There is no separate 12 KiB or 32 KiB catalogue quota. Native tests encode the complete response frame, including its session and request identifiers, and verify that the decoded catalogue is intact. Edge tests exercise both catalogues above the former limits and reject oversized ASCII and multibyte replies. Ordinary paginated results retain their existing response budget and admission rules. Neither catalogue size nor a passed frame check implies additional execution authority.

## One diagnostic chain

Keep the existing `request_id → Research invocation → job_id → source/graph step → persisted result` identities. Preserve `reason_code`, `first_unproven_fact`, `quality`, `next_action`, owner and provenance where observed. A read-only explanation must not fetch market data, start a process or write financial state. Missing retained evidence stays `UNKNOWN` / `NOT_EVALUATED`, never a fabricated historical success.

Readiness is reported independently as **CODE**, **INSTALLED**, **PHYSICAL** and **REAL**. Green unit tests never imply an accepted Windows release or a supported historical source.

## GraphGrid v2 — bounded export verification

`research.graph_grid` evaluates typed scalar overrides of one causal graph on a single immutable SHA-pinned OHLCV dataset. Its separate common train-prefix ranking selects a candidate without consulting holdout outcomes. A verified train selection **alone** does not establish the validity of every saved train/holdout leaf.

When a completed GraphGrid v2 `research.result(view="export")` is read, Research first checks the immutable batch/leaf provenance and train-selection lineage, then may perform a **read-only bounded full semantic proof**. It reuses the existing native single-result export verifier for every published variant, independently replaying train and holdout, trade/equity pages, cashflow accounting and dataset hashes. No second GraphGrid calculator or financial state is introduced. The result reports:

| Export field | Meaning |
| --- | --- |
| `integrity.train_selection_semantic_reexecution_verified` | Common train-only candidate selection recomputed; says nothing about untouched OOS results by itself. |
| `integrity.semantic_reexecution_verified` | `true` only if the entire eligible GraphGrid v2 batch and **all** leaf replays verify. |
| `integrity.semantic_reexecution_variants_verified` | Number of fully reexecuted leaves; zero when a full proof is not performed. |
| `integrity.reason_code` | Explicit bounded proof unavailability (`GRAPH_GRID_REEXECUTION_BUDGET_EXCEEDED`, `GRAPH_GRID_REPLAY_CODE_VERSION_UNSUPPORTED`, etc.), or `null` on success. A SHA-valid but semantically forged result must fail, never become a successful `NotPerformed`. |
| `integrity.historical_publication_verified` | Still `false`: SHA integrity and replay do **not** prove when an exchange observation became public. |

Full-proof admission allows no more than 8,192 bars, 16 variants and 65,536 aggregate work units (native **operator-weighted** graph work × 4); it is intentionally stricter than valid grid execution. In particular, an expensive `rolling_quantile(period)` must not pass a cheap-looking step-count estimate. Budget and version admission precede expensive source-page reads. Over-budget or incompatible older results remain readable with an explicit **`NotPerformed`**, not a fabricated positive verification. The fast immutable `Decision/v3` write path does not trigger batch-wide heavy replay. None of these fields grants live trading authority or statistical significance.

The dated [physical MCP evidence register](acceptance/537/mcp-action-evidence.md) distinguishes merged code, CI, installed Research, authenticated Edge/CONTROL checks and a retained two-variant live canary. Larger grids, historical publication timing and production load stability require separate evidence.

### GraphGrid v2 — descriptive train/OOS comparison

The existing paginated `research.result(view="variants")` can additionally project `oos_comparison` for every v2 variant. Its common train score comes **only** from the immutable, train-only selection artifact; its holdout score comes from the SHA-bound variant leaf. Candidate identity is joined by declared variant ID, graph hash and leaf result, never by page or rank position. The response includes scored bar counts and per-bar-normalized trade intensity/turnover, because train and holdout have different durations. It does **not** rank or select a new winner on holdout.

`oos_comparison.evidence_scope="sha_bound_recorded_summary"` means **structural recorded evidence**, not a replay of those calculations. The expensive semantic proof remains exclusively in `view="export"` and can return `NotPerformed` for old kernels or excessive budgets. The added projection is read-only, creates no new artifact/job, and uses the existing signed variant cursors and response-size limit. The result makes no claim of statistical significance, historical source publication time, future returns, or Engine trading permission.

### GraphGrid v2 — independent train-only cost stress

`research.graph_grid_cost_stress` starts a **separate asynchronous Research job** referencing one already completed immutable GraphGrid v2 pair `{job_id, result_id}`. Its input consists of 1–4 named counterfactual scenarios with integer nonnegative `taker_fee_delta_bps` and `slippage_delta_bps` (each no greater than 1,000; at least one increase per scenario). Scenario IDs and cost pairs must be unique. The source graph, variants, historical flags, maker fee, funding assumption, original train-selected winner and OOS artifacts are not writable by this action. The baseline must use the same replay code version as the currently installed native kernel.

Research first verifies the SHA-bound original grid, its frozen common train selection, graph-input manifest, source job identity and pinned closed-candle dataset. It then independently reruns the original baseline **on the original common train prefix** to detect a semantically inconsistent frozen ranking. Every scenario reuses the single native graph replay at its explicit increased taker fee and/or slippage, computes diagnostic train ranks and identifies whether the frozen winner remains top-ranked. The original selected variant is never replaced. Because fees and slippage affect fill economics (and slippage affects execution prices), simply subtracting an estimated penalty from recorded PnL is not equivalent and is not permitted.

Preflight charges the baseline verification **plus all scenarios** against a maximum of 64 million native work units, 8 million graph cells and 1 million source bars before loading candle pages. New evidence uses `okx.research.graph-grid-cost-stress/v1`; `research.result` exposes `summary`, SHA-bound signed paginated `variants`, and `export`. Export may additionally perform an independent semantic replay only at or below 8,192 bars and 65,536 **operator-weighted** aggregate work units; otherwise it explicitly reports `not_verified`. All scenarios are descriptive train-only counterfactuals, not an OOS optimization or proof of publication time, statistical significance, forecast performance, or trading authority.

The action's [additive acceptance register](acceptance/537/graph-grid-cost-stress.md) records code, installation and bounded live checks separately; it does not rewrite the earlier physical-acceptance history.

### GraphGrid v2 — OOS cost stress for the frozen winner only

`research.graph_grid_oos_cost_stress` starts another bounded, independent Research job from **one completed immutable train-only cost-stress v1 result** (`source.job_id`, `source.result_id`). It accepts **no additional scenarios or editable graph parameters**: the new OOS experiment must use exactly the 1–4 adverse fee/slippage deltas already pinned by the train-stress request. The source's original frozen train-selected winner is the sole evaluated candidate. When there was no eligible train winner, the request is refused before a new job or any candle-page read.

Research verifies the SHA-bound train-stress root, the original Grid v2 selection and each variant's input lineage; it recompiles the graph and admits the aggregate native work before reading candle pages. The selected original GraphGrid holdout result hash is also bound to the derived job. The native kernel first independently rechecks the frozen **train selection**, then replays the original selected graph's **baseline OOS** and requires an exact match to that original holdout hash. It separately replays this same, still-frozen graph's OOS under each inherited cost scenario. It reports descriptive holdout summary changes versus the baseline and never sorts, scores or selects candidates using holdout outcomes.

The `okx.research.graph-grid-oos-cost-stress/v1` artifact is an immutable, compact report, not a second portfolio ledger. `research.result` exposes a baseline/scenario `summary`, signed scenario pagination through `variants`, and a bounded `export` semantic proof with an explicit scope of **frozen selected graph OOS only**. Full original Grid-v2 OOS proof across all variants is **not** implied. On-read native reexecution is limited to 8,192 bars and 65,536 **operator-weighted** work units; larger results remain readable with a truthful `not_verified` status. Neither these results nor their differences establish an external data-publication time, statistical significance, future predictive performance, or trading authority.

The [new action register](acceptance/537/graph-grid-oos-cost-stress.md) is maintained independently of historical deployment evidence.
