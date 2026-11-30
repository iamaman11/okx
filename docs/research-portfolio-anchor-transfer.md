# P1-C2 — frozen portfolio anchor transfer across later SPOT periods

Governing acceptance: [#537](https://github.com/iamaman11/okx/issues/537).
Capability atlas: [#684](https://github.com/iamaman11/okx/issues/684).
Accepted P1-C1 source and economic contract:
[`research-portfolio-validation.md`](research-portfolio-validation.md).
Stage register: [`acceptance/537/portfolio-backtest.md`](acceptance/537/portfolio-backtest.md).

**Status: P1-C2 CODE, Research Ready CI, Windows INSTALLED, EDGE LIVE and
PHYSICAL — all PASS on 2026-11-30 UTC.** This is an independent acceptance
from P1-B1 and P1-C1: merged [PR #722](https://github.com/iamaman11/okx/pull/722),
exact tree `17d6d2810f9e49c0e75e600be3e0755807044026`,
[Windows CI #46328588925](https://github.com/iamaman11/okx/actions/runs/46328588925),
[CONTROL Research-only receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7265299753),
[guarded Edge deploy](https://github.com/iamaman11/okx/actions/runs/46329147574)
and [live physical evidence](https://github.com/iamaman11/okx/issues/537#issuecomment-7265361911).

## One complete Research-only scenario

An analyst has a completed, immutable P1-C1 expanding-walk-forward validation
result and wants to test whether its **last training-selected allocation**
transfers to two to four *later* market periods. The analyst supplies the
original anchor job/result IDs and new SHA-pinned SPOT candle pairs, not new
weights or signals. Research verifies the anchor and uses **the same fixed
two causal graphs, candidate weights, quote-cash ledger, execution rules and
assumed costs** on each independent later period.

This is an economic **cross-period stress observation**, not retraining,
prospective trading, a historical fill audit or an automated strategy. There
is no new database, service, graph interpreter, financial Engine dependency,
account access, real order path, FX conversion, funding, borrowing, shorts
or leverage. Historical candle-publication timing remains unverified.

## Strict typed public request

Existing `research` Work lane action `portfolio_anchor_transfer` takes:

```json
{
  "action": "portfolio_anchor_transfer",
  "idempotency_key": "transfer_2026q4_01",
  "anchor": {
    "job_id": "<completed-p1-c1-job-id>",
    "result_id": "sha256:<immutable-p1-c1-result-hash>"
  },
  "targets": [
    {
      "primary": {
        "instrument": "BTC-USDT",
        "timeframe_ms": 3600000,
        "start_ms": 1800000000000,
        "end_ms": 1800360000000,
        "artifact_id": "sha256:<later-btc-dataset-hash-1>"
      },
      "secondary": {
        "instrument": "ETH-USDT",
        "timeframe_ms": 3600000,
        "start_ms": 1800000000000,
        "end_ms": 1800360000000,
        "artifact_id": "sha256:<later-eth-dataset-hash-1>"
      }
    },
    {
      "primary": {
        "instrument": "BTC-USDT",
        "timeframe_ms": 3600000,
        "start_ms": 1800360000000,
        "end_ms": 1800720000000,
        "artifact_id": "sha256:<later-btc-dataset-hash-2>"
      },
      "secondary": {
        "instrument": "ETH-USDT",
        "timeframe_ms": 3600000,
        "start_ms": 1800360000000,
        "end_ms": 1800720000000,
        "artifact_id": "sha256:<later-eth-dataset-hash-2>"
      }
    }
  ]
}
```

The timestamp and artifact placeholders are illustrative, not existing
source evidence. Both targets must actually begin **after the anchor's full
source window ends**; a request merely having internally disjoint targets
is insufficient. Each `primary`/`secondary` is the existing strict
`JointPinnedPort`, not a newly uploaded candle array. The anchor reference
uses the existing typed `{job_id,result_id}` Research result identity.

- Exactly **2–4** direct targets, each containing **two different SPOT
  instruments** in the anchor's fixed primary/secondary order and one quote
  currency. Target pairs have identical native timeframe, start/end times,
  closed-candle grids and comparable economic basis. All targets use the
  same instruments/timeframe as the anchor.
- Every target follows the **complete anchor window** and its predecessor:
  `target[0].start_ms >= anchor.end_ms` and
  `target[i].start_ms >= target[i-1].end_ms`. Gaps are allowed; time overlap,
  reversed periods, reused dataset artifacts, swapped instruments and
  duplicate pair sources are rejected.
- Per target source: 30–8,192 declared native bars; **at least 30 scoreable
  bars after native graph warmup** must remain. The original two graph
  programs are recompiled/bound to their actual physical source ports.
  Aggregate graph-cell and memory/CPU work must fit Research's existing
  bounded admission before durable job enqueue or expensive replay.
- The request has **no fields** for target-period graph changes, weights,
  selection criterion, fees, slippage, lot sizes, cash amount, training
  fraction or execution. Unknown fields, malformed SHA/job IDs, invalid
  periods and unsupported products must fail with stable typed errors.

## Freeze before observing the targets

The anchor must identify a **completed, retained P1-C1 portfolio-validation
job**, with `job.artifact == anchor.result_id`, correct version and SHA
contents, original verified SPOT sources and no trading authority. A plain
P1-B1 portfolio result, arbitrary graph-grid result, another transfer result
or a job still running is not a valid anchor.

From its chronologically **last P1-C1 fold**, take the candidate ID selected
by *train-only* score: highest exact train net PnL, then lowest train joint
drawdown, then lexical ID. Resolve the candidate's primary and secondary
true/false weights from the anchor request. The selection must agree with
immutable fold evidence and fresh semantic reexecution of **all** anchor
candidate scores, fold ledgers, stress replays and both original sources.
The selected weights, native graph programs, rules and costs are then frozen
for the complete transfer job. **No information from any transfer target may
rank, reselect, update or refit the anchor candidate.**

## Financial model and honest comparisons

For each later pair, independently evaluate both inherited native causal
graphs on exact closed bars, map signals to the frozen integer-bps target
exposure, and use the **existing** checked `Decimal` P1-B1 shared-quote
ledger. A known changed target decided at close `t` can only fill at open
`t+1`, with the same sell-before-buy, lot flooring, notional minimum,
fee/slippage and pro-rata cash limits. `UNKNOWN` and `NO_TRADE` preserve
actual inventory and never synthesize a forced sale.

Every target period starts from **fresh 10,000 units of the quote currency**,
cash and zero base inventory. Previous target holdings, PnL and selected
candidate performance are never compounded or carried forward. Each period
reports the frozen strategy's own modelled trades, shared cash, positions,
fees, turnover, net PnL, return, close-to-close joint max drawdown and
source lineage, together with:

1. **All cash**: 100% quote-currency cash, no fills, 0% modelled return.
2. **50/50 buy-and-hold**: an initial target at the first scoreable open,
   followed by holding, under the same assumed rules and costs.
3. **Frozen cost stresses**: `fee_plus_5`, `slip_plus_5`, `joint_plus_10`
   (bps added to the anchor's taker fee, slippage, or both). No reselect.

Period durations and sample sizes must be reported as-is. Count positive
periods and periods beating buy-and-hold descriptively; do not merge
independent periods into one fabricated compounded NAV, normalize unequal
durations silently, report statistical significance or claim future alpha.
If there are too few scoreable bars, fail or label the evidence insufficient.

## Results, retention and independent acceptance

Research owns immutable root/period artifacts binding the original anchor
job/result, last-fold ID, frozen weights and all target source identities,
graph/rule/cost assumptions, actual simulated money/trade/equity evidence,
cash/buy-and-hold/stress comparisons and `side_effects="none"`.
`result(view="summary")` must provide bounded comprehensible period-level
economics; paginated `trades`/`equity` must retain signed cursor protection.
Full `result(view="export")` must SHA-check **every original and target
source** and semantically repeat the anchor selection and each transferred
period/baseline/stress under the same existing Research heavy/RAM lease.
Only genuine replay can set `semantic_reexecution_verified=true`; a root
hash check alone is insufficient. Compact MCP projections should identify
their omitted detailed fees, turnover and producer provenance honestly.
Publication-time proof remains unavailable, so even a fully recomputed
transfer has `historical_publication_verified=false`, overall partial
quality and `trading_authority=false`.

Before any P1-C2 **CODE PASS**, require executable tests for:

1. Last-fold **train-only** selection (including near-ties), immutable anchor
   matching, semantic replay, and a future-target poison test proving the
   selected ID and weights cannot change.
2. Independent Decimal cash/fee/NAV arithmetic across at least two transfer
   periods; exact next-open intent, separate 10k accounts and baseline/stress
   comparison without local retuning or compounding.
3. Invalid/unfinished/foreign/expired anchor, corrupted result/source SHA,
   insufficient warmup, timestamp overlap including anchor-to-target,
   duplicate datasets, wrong symbol/quote/unit, malformed or forged cursors,
   cost/resource overflow, cancellation and restart/retention.
4. Strict Rust/Edge action schema parity, Research-only dependency audit,
   bounded result-size tests and complete full-semantic Export.

**Acceptance witnessed:** 379 Windows Research service tests passed, plus
Rustfmt/Clippy, IPC, component build, strict Edge contracts and live schema.
An accepted four-fold P1-C1 anchor's last TRAIN winner was held fixed over
two later 58-bar public OKX BTC/ETH source pairs with 53 scored bars each.
Authenticated transfer job `0736a6df0fed40049690eefcd94b96398e51f869c30735fb95e521d1d852252e`
produced immutable result
`sha256:53950da03b921029c8cb00fe778d9885a7a36861691395c9443c6641c26024cf`.
Full `Export` reexecuted the anchor and both transfer periods, verified all
source checksums and retained `semantic_reexecution_verified=true`. Both
independent modelled PnLs were positive (+40.5226248319185 and
+14.6985560561651 USDT) yet **neither beat its 50/50 buy-and-hold**;
adverse frozen costs made both negative. Signed cursor pagination read all
61 trade, 106 equity and 56 P1-C1 `variants` economic rows, and a forged
cursor failed with `INVALID_CURSOR`. Independent Engine PID/start/SHA were
unchanged. Full numbers and source identities are recorded in the
[P1-C2 acceptance register](acceptance/537/portfolio-backtest.md) and
[physical receipt](https://github.com/iamaman11/okx/issues/537#issuecomment-7265361911).
This proves counterfactual economics and process isolation only, **not**
historical publication timestamps, real fills, financial-SQLite byte identity,
pooled significance or prospective performance. `quality=partial` remains
correct, and no trading authority is granted.
