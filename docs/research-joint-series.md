# Research joint series: one owner, two typed ports

This is a **descriptive Research job**, not a trading strategy or portfolio
backtest. Its input is a pair of immutable `okx.research.dataset/398.2` SPOT
OHLCV artifacts. The Research owner verifies both SHA trees **before**
catalog admission and **again** after its existing resource lease.

## Path through existing layers

1. `okx-research-protocol::analytics::JointAnalysis` validates the closed
   ranges, fixed SPOT instruments, two artifact IDs and explicit join policy.
2. `okx-research-service::analytics::research` binds both `Close` source ports,
   checks compatible quote currency and verifies immutable datasets. Neither
   SQL nor HTTP is touched on a failed preflight.
3. The established `Jobs → ResourceGate → CpuExecutor` path runs
   `analytics::joint_series`, with no independent scheduler or database.
4. Pure `okx-strategy-core::joint_series` projects only **completed** source
   bars onto primary bar-close decision times. `ExactClosed` never fills;
   `LastCompleted` is an explicit, finite-age policy. An unknown latest source
   bar cannot be replaced by an older known value.
5. `paired_return_pearson` works on dimensionless **adjacent close-to-close
   returns**, not on raw BTC/ETH prices. It requires same-timeframe exact joins
   and at least 30 paired returns. As-of projections cannot inflate sample
   counts by repeating the same higher-timeframe value.
6. The existing immutable artifact store retains both source references,
   their hashes, bounded sample, coverage counters and stable gap reasons.
   Result `summary`/`export` are separate from trades/equity/variants.

## Deliberate limits

- Current candle captures do **not** prove historical venue publication time.
  Quality is `counterfactual_closed_bar_only_publication_time_unverified`;
  `historical_observed` is rejected. No retrospective statement is a live
  execution permission.
- Only confirmed SPOT data with matching quote currency are supported. No
  implicit FX, contract conversions, synthetic spread, cointegration, hedge
  ratio, multi-leg ledger or Engine signal.
- No new dependencies, runtime, database or service. New operations belong in
  the existing pure typed core, while sources and evidence remain in Research.
- P1-A2 may bind a secondary feature to a graph **after calculating its own
  indicators on its native timeframe**. Applying EMA after repeating hourly
  closes on a five-minute grid would change the mathematical operation.

## Diagnostics and tests

`JOINT_*` terminal failures have the same safe codes in live Rust snapshots and
restored SQL readback. Per-decision gaps distinguish `NO_COMPLETED_SOURCE_BAR`,
`NO_EXACT_CLOSE`, `SOURCE_VALUE_MISSING` and `SOURCE_BAR_STALE`; missing values
are never coerced to zero. Tests cover future-tail invariance, source gaps,
stale windows, 1h→5m closed-time projection, ≥30 return pairs, corrupted source
hashes, mixed quotes, restart and zero public HTTP fallback.
