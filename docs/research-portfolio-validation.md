# P1-C1 — bounded portfolio walk-forward validation

Canonical governing specification: [#537](https://github.com/iamaman11/okx/issues/537).
Capability atlas: [#684](https://github.com/iamaman11/okx/issues/684).
P1-B1 existing financial model and physical evidence:
[`acceptance/537/portfolio-backtest.md`](acceptance/537/portfolio-backtest.md).

**Status: proposed implementation; CODE, CI, INSTALLED, EDGE LIVE and PHYSICAL
acceptance remain PENDING until evidence for the exact new tree exists.**
P1-B1's existing acceptance is independent and must not be downgraded or
mistaken for acceptance of this opt-in extension.

## User scenario and scope

An analyst supplies two distinct SHA-pinned SPOT closed-candle sources in
one quote currency, two native Boolean/Event causal graphs, one existing
SPOT execution-cost/rule set and a small collection of alternative capital
allocations. One `research.portfolio_backtest` call then asks whether the
strategy survives repeated chronological out-of-sample windows and modest
changes to **assumed** fees/slippage, rather than reporting a single lucky
70/30 split. Results include source identity, model assumptions, candidates
tried, frozen winner, fees, trades, shared quote cash, net PnL, joint
drawdown, cash and 50/50 buy-and-hold baselines, and verifiable export.

This is still **counterfactual Research-only SPOT accounting**, with no
shorting, lending, borrowing, margin, derivative/funding contracts, FX,
account access, real order route or trading authority. It must reuse the
existing Research artifact/job SQLite, bounded CPU/resource admission,
causal graph evaluator, `PortfolioReplay` Decimal ledger and strict Edge
transport. No new Worker, database, service, graph interpreter or financial
Engine dependency is justified.

## Opt-in strictly typed request

The ordinary P1-B1 request, **without `validation`**, is unchanged: the
original `primary_weights` and `secondary_weights` remain the only weight
pair, with fixed 70/30 train/OOS and the exact old result schema/identity.
The following object is an optional **addition** to that request:

```json
{
  "validation": {
    "kind": "expanding_walk_forward",
    "train_fraction_bps": 7000,
    "folds": 3,
    "candidates": [
      {
        "id": "btc_bias",
        "primary_weights": { "on_true_bps": 6000, "on_false_bps": 0 },
        "secondary_weights": { "on_true_bps": 3000, "on_false_bps": 0 }
      }
    ]
  }
}
```

- Existing top-level `primary_weights` and `secondary_weights` together
  form the implicit named candidate `base`; `candidates` contributes 1–7
  additional named pairs. Total attempted weight candidates: 2–8.
- `train_fraction_bps` is 5000–9000; `folds` is 2–4; each OOS fold must
  contain at least 30 eligible closed bars and the initial training prefix
  at least 60. Both sources stay under 8,192 native bars and the aggregate
  execution/replay budget is checked **before** materializing market data.
- Every candidate must have a short unique stable identifier and explicit
  integer-bps weights. Check all combinations of primary/secondary true
  and false weights: aggregate allocations must never exceed 10,000 bps.
  Remaining capital is quote cash, not borrowed funding. Reject unknown
  JSON fields, duplicated IDs, mixed quote currencies/products/grids,
  invalid time, unverified source manifest and exceeded budgets pre-job.
- Missing native graph output is **UNKNOWN**, not a synthetic `false`, a
  forced sell or proof of signal availability. Initial native warmup is
  `NO_TRADE`. A changed known allocation can fill only at next-bar open.

## Chronological selection and economic evaluation

Let `N` be the number of exact-grid bars, `K` the number of folds and
`S=floor(N*train_fraction_bps/10000)`. Fold `i` has:

```text
train_end_i = S + floor((N-S)*i/K)
oos_start_i = train_end_i
oos_end_i = S + floor((N-S)*(i+1)/K)
```

Every fold fits/selects exclusively on its preceding native-bar prefix,
never on any observation in its own or a later OOS. Earlier OOS may be
historical *training* context for a later expanding fold, but it does not
retroactively change its original decision. The two pinned graphs are
evaluated once with their existing causal semantics. Every candidate maps
the same closed signals into a different *typed* `TargetExposure` series;
the shared economic ledger is never reimplemented for individual assets.

At each fold select one candidate by deterministic predeclared order:
**highest exact train net PnL, then lowest train max drawdown, then lexical
candidate ID**. Persist every attempted candidate, train score and chosen
identity as immutable evidence. Freeze the selected allocation for OOS;
never choose or rerank from its future price path. Parameter exploration
must report its true attempt count, not an unadjusted significance claim.

Each OOS fold starts from a **fresh 10,000 units of the shared quote
currency**. Its initial cash, positions, fees, turnover, trades, NAV,
return and drawdown are independent from earlier folds; fold returns are
reported as a distribution, **not secretly compounded**. Compare each
fold to the same-fee/slippage 50/50 buy-and-hold and 100% cash baselines.
Run the frozen winner again with these named hypothetical cost shocks:
`fee_plus_5`, `slip_plus_5`, `joint_plus_10` (increments in basis points).
Stress never triggers a new winner selection. Costs exceeding the defined
model range fail with a typed reason, never overflow or silently clip.

OOS `pnl > 0` on one short period is not statistical significance. Even
with multiple folds, sample dependence, hypothesis count and publication
time are material limits. Inadequate sample size must be explicit
`INSUFFICIENT_EVIDENCE`/not verified; the first slice does not invent
DSR, PBO, bootstrap confidence intervals or profitability forecasts.

## One existing owner per layer

| Owner | Responsibility |
| --- | --- |
| Strategy Core | Pure exact fold arithmetic and stable train-only selection; no source/network/SQL |
| Research Protocol | Strict discriminated `validation` schema, candidate IDs and budget/weight preflight |
| `okx-research` | Reuse original checked Decimal shared-cash two-SPOT next-open replay unchanged |
| Research Service | One existing CPU/memory-heavy lease, SHA-checked source binding, candidates/folds, immutable artifacts, retention and cancellation |
| Edge/MCP | Strict Work-only JSON projection and errors; update `research.capabilities` with supported validation mode |
| Engine, CONTROL, financial SQLite | **No changes**; no trading rights or account mutations |

Old P1-B1 result IDs and output shape must remain valid. New results carry
a distinct versioned validation schema, original source artifacts/digests,
graph/weight/rules/cost identities, fold boundaries, all candidate scores,
selected IDs, OOS/stress/baselines and exact cashflow evidence. Read-only
result pages remain bounded/signed. `result(view="export")` must **load both
original SHA-checked sources and semantically recompute every candidate,
fold, winner, baseline and cost stress case** under the existing heavy
lease. Hash-only verification cannot return `semantic_reexecution_verified`.
Unknown historical publication timing still produces an honest partial
quality, even if all source checksums and arithmetic reexecution pass.

## Acceptance gates

1. **Independent oracle:** exact train/fold boundaries, selected candidate,
   changed next-open fill, buy/sell cash identity, fee and NAV across three
   folds; separate from the replay implementation.
2. **No future leak:** changing only the later OOS suffix cannot affect
   earlier decisions, training winner, target quantity, fills or hashes;
   changing a future execution open cannot change the original close-sized
   order intent. Stress cost cannot revise a selected candidate.
3. **Negative contract:** reject >100% allocations, duplicate/unknown
   candidates, malformed fields, impossible fold grid, inadequate sample,
   bad/foreign/expired SHA, future-return graph, nonzero maker fee, corrupt
   manifest, resource overflow and forged signed cursor.
4. **Full evidence:** both pinned datasets and all child artifacts survive
   Research restart/retention; export does complete bounded semantic replay
   and checks all referenced summary/candidate/fold/stress hashes.
5. **Owner and runtime:** Rust/Edge fixtures, numerical tests, architecture
   dependency audit, Windows Research-only Ready CI and real IPC PASS for
   one SHA/tree; CONTROL installs Research only; guarded Edge deploy;
   authenticated live longer-window two-SPOT test; independent Windows
   verification of unchanged Engine PID/executable SHA. Do not infer
   byte-for-byte financial-SQLite identity from PID alone.

Record each stage with `CODE / INSTALLED / PHYSICAL / REAL` evidence,
`request_id → job_id → source → graph → candidate → fold → target → trade
→ ledger → export`, stable first-reason code, version and exact source
hash. Counterfactual venue data do **not** prove historical publication
timestamps, exchange execution or future results.
