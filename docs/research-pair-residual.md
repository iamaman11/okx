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

## P1-A3b: causal train-prefix return OLS

The same `pair_residual_study` action accepts a separate, versioned
`train_prefix_return_ols_v1` model. The caller supplies an explicit
`train_fraction_bps` in `[5000, 9000]` (for example `7000` for a 70/30 split).
The split is based on the original chronological **native closed-bar grid**,
not on the number of valid observations; missing returns cannot shift the
boundary or move future samples into the training prefix.

For a valid pair of *adjacent* native simple returns `(rA, rB)` inside the
training prefix, the pure Strategy Core fits an intercept and slope using
centered online covariance and variance (at least 30 valid training pairs):

```text
beta  = covariance(rB, rA) / variance(rB)
alpha = mean(rA) - beta * mean(rB)
```

The fitted `alpha` and `beta` are frozen before scoring any holdout close.
Each eligible holdout observation reports the dimensionless return residual
`rA(t) - alpha - beta*rB(t)`. The first holdout return may refer to the last
train close as *past* context, but is never used to fit coefficients. No
training row is scored with a model trained on its own future.

- Training-pair insufficiency or (near-)zero secondary-return variance yields
  an explicit typed fit issue, null coefficients and no scored holdout rows.
  Numeric overflow and out-of-bounds fitted coefficients fail explicitly.
- Source gaps are not forward-filled, skipped across, or interpreted as zero;
  each affected row retains its precise source reason.
- The v2 immutable result separates train counts, the split close, fitted
  parameters, holdout coverage, statistics and unavailable reasons. A bounded
  sample shows the first 25 and last 25 **holdout** decisions (or all if at
  most 50), each with the original `source_index` and close timestamp.
- The original `fixed_return_beta` model and its v1 result remain intact.
  Neither variant claims full semantic result reexecution, historical
  publication timing, stationary residuals, cointegration, a hedge quantity,
  two-leg portfolio economics or live trading authority.

This is a reproducible *research fit and holdout check*, not a pairs trading
strategy. Independent OOS statistical applicability checks and a typed
multi-leg economic ledger remain separate work. No additional database,
executor process or mathematics implementation at MCP is needed.

## P1-A3c1: opt-in causal out-of-sample skill evidence

The strictly typed `train_prefix_return_ols_diagnostics_v1` model reuses the
same one-predictor frozen-return-OLS evaluator and `train_fraction_bps` grid
validation, but requests **additional applicability evidence** in a new
immutable result schema **v3**. The existing `train_prefix_return_ols_v1`
request continues publishing the unchanged v2 result. Historical v1/v2
artifacts remain readable, and the new request has its own job/semantic
identity; no extra MCP tool, SQL database, process or exchange call exists.

For every genuinely valid holdout return pair, compare both predictions on
**exactly the same row**. The benchmark is the mean primary return measured
exclusively on the training prefix, fixed before the holdout:

```text
y_model(t)    = alpha_train + beta_train * secondary_return(t)
y_baseline(t) = mean(primary_train_returns)
OOS_skill     = 1 - SSE(y_holdout - y_model) / SSE(y_holdout - y_baseline)
```

- The `summary.applicability` object reports the frozen train mean, train R²
  (only an *in-sample* descriptive statistic), the number of actually scored
  holdout pairs, the two comparable holdout RMS errors and OOS R² versus that
  frozen benchmark. A **negative** OOS R² is retained: the model was worse
  than the naive train-only baseline on this particular holdout.
- At least **30 valid scored holdout pairs** are required before an OOS skill
  estimate is reported; smaller samples retain descriptive RMS values when
  available, with status `insufficient_holdout_pairs` and null OOS R².
  Unavailable fit and degenerate baseline instead report typed
  `model_unavailable` / `degenerate_baseline` statuses and null metrics as
  appropriate. Unavailable source rows are never treated as zero returns.
- `stationarity` remains `not_tested`, `price_cointegration` is
  `not_applicable_to_return_ols`, and `trading_profitability` is `not_tested`.
  These are **return** regressions, not cointegration tests of price levels,
  evidence of a tradable price spread or validated trading performance.
- The service publishes statistics produced by Strategy Core, retains SHA
  proofs of both source artifacts, and exposes the existing bounded first/last
  holdout sample through Summary/Export. `publication_time_verified:false`
  and `semantic_reexecution_verified:false` remain honest: neither full
  aggregate replay nor historical timestamp proof was added.

Next slices must separately address temporal folds/walk-forward and sensitivity,
correctly specified price-level stationarity/cointegration with independent
oracles, deep full-aggregate Export proof and two-leg economic/position ledger.
