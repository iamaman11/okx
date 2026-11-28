# Pair return residual: typed relative-return arithmetic

P1-A3a adds a **descriptive** two-source Research experiment. It does not
subtract prices from different assets, estimate a hedge ratio, claim
cointegration, construct portfolio PnL or grant trading authority.

## One owner per layer

1. **Research Protocol**: a versioned `pair_residual_study` requires two
   SHA-256-pinned SPOT OHLCV source ports and an explicit
   `fixed_return_beta` model. The finite, bounded coefficient is a caller
   hypothesis with **no inferred or trained origin**. Both ports must have
   the same native timeframe and compatible quote currency; the only legal
   alignment is `exact_closed`. Historical publication time remains unproven,
   so `counterfactual` is mandatory.
2. **Strategy Core**: the single existing source-aware `join_closed_series`
   supplies exact-close alignment. The pure paired-return evaluator computes
   two **adjacent** simple returns and their dimensionless residual, then
   bounded descriptive statistics. Missing a source at either close breaks
   both adjacent return pairs; there is no silent as-of, fill-forward or
   skip-back to an older price.
3. **Research Service**: the existing owner verifies both immutable source
   hashes, product/quote/time basis, deterministic work and memory admission,
   then uses its CPU executor and job SQL. A separately versioned result has
   a bounded sample, typed missing reasons, source/model provenance, Summary
   and Export, and both source ancestors in retention.
4. **MCP**: strictly validates and transports the DTO to the Research owner.
   No mathematical executor, new tool namespace, market mutation or finance
   database access is introduced at the edge.

## Mathematical and temporal meaning

For each eligible close time `t`, only **two consecutive closes** of each
instrument on the same exact time grid may contribute:

```text
r_primary(t)   = primary_close(t)   / primary_close(t-1)   - 1
r_secondary(t) = secondary_close(t) / secondary_close(t-1) - 1
residual(t)    = r_primary(t) - beta * r_secondary(t)
```

The returns and residual have type `Ratio`, while `beta` is a dimensionless
`Coefficient`. Raw BTC/ETH prices are each `quote_currency / base_asset`
with **different base assets**, so `BTC_price - beta * ETH_price` is not a
valid operation here. A fitted hedge ratio, price spread, trading basket,
OLS model and stationarity test each require a separate explicit contract.

The first closed bar is missing by definition. A missing previous or current
secondary close makes the residual unknown, with a typed reason. All prices,
returns, products and residuals must be finite; prices must be positive.
Changed-future-prefix tests prove earlier values do not depend on future
observations. Content-addressed OHLCV proves dataset integrity, **not**
historical venue publication latency or availability.

## Acceptance boundary

- Numeric oracle: primary `[100,110,99]`, secondary `[200,210,189]`, beta 2
  gives residual `[null,0,0.1]` within bounded floating tolerance.
- Reject differing source timeframes, non-SPOT products, mismatched quote
  currencies, invalid beta, bad SHA and numeric overflow without admitting a
  durable job or contacting the exchange.
- Preserve restart/idempotency, CPU/resource cancellation, Export integrity,
  bounded sample and two-source artifact retention. Unsupported trade,
  equity and portfolio views must fail explicitly.
- Full semantic reexecution of **all** reported aggregates is not yet proven
  by verifying the sampled page. Never represent sample checksums as an
  independent recomputation of the experiment.

`nalgebra` and `statrs` are not required for explicit fixed-beta arithmetic.
Re-evaluate them only for an independently tested rolling/train-prefix
regression or statistical applicability checks. An extra SQL/OLAP database,
process, DSL or signal engine is unnecessary for this slice.
