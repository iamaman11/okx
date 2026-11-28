# Joint graph study: native indicators before a causal join

P1-A2 adds a **descriptive** Research study of two closed-candle graph
predicates. It does not add a second graph evaluator, cross-asset price
arithmetic, a trading signal authority, or a two-leg portfolio backtest.

## One owner per layer

1. **Protocol**: `joint_graph_study` carries two immutable SHA-256 SPOT source
   ports, two ordinary `GraphSignalSpec` fragments, an explicit exact/as-of
   join, and a typed `and`/`or` gate. Predicates must project Boolean/Event as
   `target_if_true=1`, `target_if_false=0`, `missing=hold`.
2. **Strategy Core**: the existing typed `CheckedComposition` compiler and
   `CausalGraphStream` run each fragment independently on its **native**
   timeframe. The existing `joint_series::join_closed_series` projects only
   completed secondary results to primary close-time decisions. The gate uses
   the same strict-null Boolean oracle as ordinary series compositions.
3. **Research Service**: pre-SQL typed source binding, product/quote
   compatibility, graph compile/warmup/work budget, immutable source SHA
   verification; then the existing resource lease, CPU executor, job SQL,
   artifacts, retention, result projection and diagnostics.
4. **MCP**: strict input transport only; no duplicated evaluator or implicit
   conversion. Capabilities distinguish this study from a graph backtest.

## Time and numeric meaning

- A BTC `1h` EMA20 is calculated from **20 native hourly observations**, not
  from a BTC price repeated on 240 ETH `5m` observations. A completed 1h
  feature becomes eligible at its bar **close**, never before.
- `exact_closed` never implicitly reuses a prior hour. `last_completed` has a
  user-declared positive maximum age. An unknown latest source observation
  remains unknown; the join does not skip it in favor of an older value.
- This slice uses **strict null propagation** for the Boolean gate, matching
  the current series `and`/`or`: both inputs must be known to produce a known
  result. It does not silently interpret missing data as false.
- A native predicate is a feature, not a position or an order. Combining two
  predicates produces a descriptive Boolean observation, not a joint ledger,
  cost model, cross-asset hedge ratio, or proof of historical availability.
- Current immutable OHLCV proves content integrity, not historical venue
  publication time. Thus only `counterfactual` is allowed.

## Acceptance and limits

Two SHA-valid SPOT series with compatible quote currencies, no external
source reads on pinned replay, strict combined bar/graph-cell budget, native
warmup, no-future and changed-future-prefix tests, stale and missing counts,
restart and export integrity, two-source retention reachability, and explicit
unsupported trade/equity views. The existing Engine/TradeService/RiskBook and
financial SQLite are out of scope.

**Next boundary:** arbitrary cross-asset price transformations require fully
bound product/currency units and their own economic reference; a single DAG
with freely interleaved cross-instrument nodes is **not** implied by this
two-fragment Boolean gate. Do not mark pair trading or live deployment ready.
