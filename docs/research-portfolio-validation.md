# P1-C1 — bounded portfolio walk-forward validation

Canonical governing specification: [#537](https://github.com/iamaman11/okx/issues/537).
Capability atlas: [#684](https://github.com/iamaman11/okx/issues/684).
P1-B1 existing financial model and physical evidence:
[`acceptance/537/portfolio-backtest.md`](acceptance/537/portfolio-backtest.md).

**Status: CODE / CI / INSTALLED / EDGE LIVE / PHYSICAL — PASS** for the
accepted P1-C1 hotfix [#720](https://github.com/iamaman11/okx/pull/720),
merged as `7828975855ee5bf18eef3723359344464403905e`, exact tree
`aedf4c09292504c49ae1a749acfc35806267d39e`. Base implementation
[#719](https://github.com/iamaman11/okx/pull/719) merged as `5a300fa…`
(tree prefix `22dbc…`). P1-B1's earlier acceptance stays independent.

Acceptance evidence: Windows Research Ready
[CI #46324606637](https://github.com/iamaman11/okx/actions/runs/46324606637)
PASS (**368 tests**); Research-only CONTROL
[receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7264707660)
with worker PID `26420`, executable SHA-256
`884cb89c2bb11e30d07ca9be81ac98e9f62145f0bbcad365f079bc5f33cfe5c8`;
guarded Edge [deployment #46325128277](https://github.com/iamaman11/okx/actions/runs/46325128277)
PASS. Authenticated live **360-bar, 4-fold, 8-candidate** BTC-USDT/ETH-USDT
job `93835f7b395d1eaf415a9429383e4447bb382c64a797963db17a976a667755fd`
produced immutable result
`sha256:e7583a7d635ed26e7e48dde963305aec1833418c29092bc966734fbed5128b0a`;
the two pinned dataset artifact hashes start `355916b4…` and `4db5c1a0…`.
Both sources and full semantic reexecution were verified, and a forged
result cursor returned `INVALID_CURSOR`. A separate authenticated three-fold,
three-candidate job also completed (job prefix `08a6bb6…`, result prefix
`sha256:e78db1…`). Windows verification found Engine PID `13048` and
executable SHA-256
`1afb9370c64d2b2db68fe6aeebddcdfdb55a653e3f52e65ea2420e0750d06031`
unchanged; this does **not** attest byte-identical Engine financial SQLite.

## User scenario and scope

An analyst supplies two distinct SHA-pinned SPOT closed-candle sources in
one quote currency, two native Boolean/Event causal graphs, one existing
SPOT execution-cost/rule set and a small collection of alternative capital
allocations. One `research.portfolio_backtest` call then asks whether the
strategy survives repeated chronological out-of-sample windows and modest
changes to **assumed** fees/slippage, rather than reporting a single lucky
70/30 split. Immutable artifacts retain source identity, model assumptions,
candidates tried, frozen winner, fees, trades, shared quote cash, net PnL,
joint drawdown and baselines. The public MCP response returns a deliberately
**compact** subset plus verified export flags, described below.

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

Old P1-B1 result IDs and output shape remain valid. New results carry
a distinct versioned validation schema, original source artifacts/digests,
graph/weight/rules/cost identities, fold boundaries, all candidate scores,
selected IDs, OOS/stress/baselines and exact cashflow evidence. Read-only
result pages remain bounded/signed. `result(view="export")` **loads both
original SHA-checked sources and semantically recomputes every candidate,
fold, winner, baseline and cost stress case** under the existing heavy
lease. Hash-only verification cannot return `semantic_reexecution_verified`.
Unknown historical publication timing still produces an honest partial
quality, even when all source checksums and arithmetic reexecution pass.

## Accepted public Summary / Export v1 projection

The compact `validation` object has projection schema
`okx.research.spot-portfolio-validation-compact/v1`. `result(view="summary")`
returns source identities/hashes and limited economic basis, fold boundaries,
attempted candidate IDs and train net PnL/drawdown, frozen selected IDs,
selected OOS net PnL/return/max drawdown/trade count, 50/50 buy-and-hold
comparison, cash baseline and three frozen-candidate cost-stress PnLs.
`result(view="export")` repeats that compact selection/economics projection
and adds verified source checksum, fold-artifact references, full semantic
reexecution, candidate-score and frozen-stress integrity flags. Export's
`integrity.quality="partial"` is **expected** because
`historical_publication_verified=false`; verified arithmetic does not prove
historical publication timing or statistical significance.

The **ordinary MCP Summary/Export response is not a raw evidence bundle**:
it intentionally omits the full per-fill fee breakdown, aggregate turnover,
complete Decimal cash/inventory/NAV ledger, every train hash and producer
source/binary provenance. Those details stay in the retained immutable
Research root/fold evidence and are checked by full semantic Export replay;
`view="trades"` and `view="equity"` provide signed, bounded pages for their
respective modelled rows. Export verification is therefore stronger than a
hash check, but the compact export response is not a downloadable full
provenance/financial-audit report. A later UX/API slice may expose those
details explicitly without altering this accepted v1 economic model.

The authenticated maximum-config canary returned a **9,594-byte Summary**
and a **9,958-byte Export**, with **820 trade** and **1,230 equity** rows
accessible through pagination. The smaller three-fold/three-candidate live
job returned **5,406** and **5,696** bytes respectively. These bounded
wire sizes are evidence for the **tested** requests, not a proof that all
possible future payloads have identical size.

## Acceptance gates and accepted scope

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

The linked #719/#720, CI, CONTROL, guarded Edge and live canaries above
establish the accepted stages. Retain each stage's `CODE / INSTALLED /
PHYSICAL / REAL` evidence,
`request_id → job_id → source → graph → candidate → fold → target → trade
→ ledger → export`, stable first-reason code, version and exact source
hash. Counterfactual venue data do **not** prove historical publication
timestamps, exchange execution or future results.
