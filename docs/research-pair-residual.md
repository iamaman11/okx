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

For every genuinely valid holdout return pair, compare both **ex-post
contemporaneous return explanations**, not tradeable forecasts, on **exactly
the same row**. The secondary return at time `t` is only known when that
same closed bar is available. The benchmark is the mean primary return measured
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

## P1-A3c2: bounded expanding walk-forward checks

The typed `expanding_walk_forward_return_ols_v1` model is a **fourth opt-in**
variant of the existing `pair_residual_study` action. Its bounded input is
`train_fraction_bps` in `[5000,9000]` and `folds` in `[2,4]`. Pre-SQL
validation rejects a native source grid that cannot accommodate more than
30 initial training bars and at least 30 bars in *every* holdout fold.
Actual complete/available pairs can still be fewer; this produces typed
unavailability, never an artificially shortened holdout period.

With `N` closed source bars, `S=floor(N*train_fraction_bps/10000)`,
`H=N-S`, and `K=folds`, chronological fold `i` is exactly
`[S+floor(i*H/K), S+floor((i+1)*H/K))`. Boundaries are determined from
the **original native closed-bar index**, before examining missing values,
so a source gap cannot move the time window:

1. Fit intercept, slope and frozen train-mean benchmark using only the
   available adjacent return pairs at indices **strictly before** this
   fold's start. Fit remains subject to the original `>=30` valid
   training-pair and variance guards.
2. Score each eligible adjacent return **only within** this fold. The
   previous closed bar can supply past return context; there is no gap
   bridging, forward fill or future fit.
3. At the **next** fold, already completed observations from earlier
   holdouts may legitimately become part of an *expanding* historical
   training prefix. Earlier fits, predictions, row status and scores
   cannot change when a later suffix changes.

Each fold reports its original train/holdout boundaries, valid training
pairs, fitted coefficients or typed fit issue, exact holdout coverage,
frozen train baseline, model/baseline RMS, signed OOS `R²` and typed
`holdout_status`. An OOS skill is defined only with at least 30 genuine
scored holdout return pairs and a nondegenerate baseline. A negative score
is informative. The top-level range between the minimum and maximum
available fold scores describes **temporal variation**, not statistical
significance: folds are sequential and *not independent*. In particular,
do not take an unweighted arithmetic average of fold `R²` values.

The new immutable Research result has its own `pair_return_walk_forward`
kind, `pair-return-walk-forward-result/v1` schema and separate job/semantic
fingerprint; the old fixed-beta and frozen single-split v1/v2/v3
results are unaffected and remain readable. For audit, each fold contributes
up to its **first four and last four** holdout rows (at most 32 total),
preserving native `source_index`, close time and original source-gap reason.
The existing source SHA, retention, bounded CPU executor, cancellation and
Summary/Export verification remain the only storage/execution owners;
the new result does **not** add a database or Worker.

This is strictly `contemporaneous_return_explanation`. Both assets' returns
for interval `t` become observable only after their respective bar close,
so **`forecast_verified:false`** and strategy signal, trade count,
position model and PnL remain null. Likewise `stationarity:not_tested`,
`price_cointegration:not_applicable_to_return_ols`,
`trading_profitability:not_tested`, `publication_time_verified:false`
and `semantic_reexecution_verified:false`. The latter still requires
bounded *full-aggregate* replay, not merely SHA-verified bounded rows.

Further work must independently specify lagged/available-at features if
pre-close prediction is intended, examine parameter sensitivity and folds
under varied data gaps, test properly specified **price-level**
stationarity/cointegration where warranted, and build any two-leg
execution economics only in the Engine-owned ledger.

## P1-A3c3: finite sensitivity and one-bar-lagged return OLS

P1-A3c3 extends the **same** `pair_residual_study` request rather than adding
another executor, database, Edge tool or trading route. Both variants require
two immutable, SHA-verified, exactly aligned SPOT source histories with the
same quote currency and the existing `counterfactual` data mode.

### Sensitivity is a diagnostic matrix, not a parameter selector

`sensitivity_walk_forward_v1` supplies a deterministic Cartesian grid with
`fraction_start_bps`, `fraction_step_bps`, `fraction_count`, `folds_start` and
`folds_count`. The fraction changes by the specified number of basis points;
fold count increments by one. Fraction-major/fold-minor order is fixed. The
grid contains **1–8 unique configurations**, each within the existing
5000–9000 bps / 2–4 folds range. Before the job or source I/O, the protocol
rejects impossible native train/holdout grids, duplicate fractions, checked
arithmetic overflow and more than 8,000,000 aggregate fold-bar evaluations.

The pure Strategy Core evaluates each configuration through the **existing**
expanding walk-forward OLS implementation, sequentially within the same
bounded Research resource lease. Each result retains its own chronological
train/holdout boundaries, fitted parameters, availability statuses, signed
OOS skill and immutable sample. No best model, automatic OOS winner, averaged
cross-configuration score or trading recommendation is produced. Distinct
training fractions generally yield **different holdout time intervals**:
their OOS scores are not directly comparable without a separately proved
common evaluation clock. The result declares that comparison unproven.

### The lagged predictor is available only by closed-bar ordering

`lagged_return_ols_v1` takes `train_fraction_bps` and freezes the existing
OLS fit on its native chronological training prefix. Its one permitted
predictor is the *previous* secondary return:

```text
target(t) = primary_close(t) / primary_close(t-1) - 1
feature(t) = secondary_close(t-1) / secondary_close(t-2) - 1
model(t)  = alpha_train + beta_train * feature(t)
```

The first two target rows cannot have a valid predictor. A missing required
source close at `t-2` or `t-1` makes the target feature unknown; the current
secondary close at `t` cannot affect the target's prediction. The row sample
records both `predictor_closed_ms` and `decision_closed_ms`, with the former
strictly earlier. The frozen training mean remains the OOS baseline, and
negative OOS skill must not be hidden. Neither feature values nor labels may
be forward-filled or shifted across gaps.

The `research.result` `summary` readback is a **bounded page** of the immutable
holdout sample (at most the stored first 25 and last 25 rows), not an unbounded
array. `limit` requests at most 1–50 rows; the native service may return fewer
to stay within the Edge response budget. Read `returned_rows`, `total_rows`
and the signed `next_cursor` to traverse the entire stored sample in order.
Every page verifies the complete source manifests and stored sample before
returning any subset. The `export` view remains a compact integrity report,
not a second source of sampled rows.

This proves **causal closed-bar ordering only**. It does not prove venue
publication latency, point-in-time availability to a real subscriber, or a
profitably executable signal. The result must report
`historical_publication_verified:false`, `publication_time_verified:false`,
`semantic_reexecution_verified:false`, and no live trading authority. Full
aggregate reexecution, genuine venue-time evidence, price-level
cointegration, multi-leg economics and real Engine integration remain
separate acceptance work under #684 and #537.
