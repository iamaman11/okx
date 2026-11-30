# P1-B1 — two-SPOT shared-capital portfolio backtest

Governing acceptance: [#537](https://github.com/iamaman11/okx/issues/537).
Capability scope and ordering: [#684](https://github.com/iamaman11/okx/issues/684).
This is **one Research-only vertical slice**, not a second roadmap or
strategy/runtime framework. The action does not authorize orders, read an
account, change Engine/RiskBook, or touch Engine's financial SQLite.

| Action | Code/PR | Research Ready CI | Windows installed | Edge/live MCP | Physical Engine isolation |
| --- | --- | --- | --- | --- | --- |
| `research.portfolio_backtest` | **PASS** [#717](https://github.com/iamaman11/okx/pull/717) | **PASS** [#46316568603](https://github.com/iamaman11/okx/actions/runs/46316568603) | **PASS** [CONTROL receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7263570866) | **PASS** [Edge deployment](https://github.com/iamaman11/okx/actions/runs/46317261904) and authenticated canary | **PASS** Engine PID/executable SHA unchanged |
| `research.portfolio_backtest` with P1-C1 `validation` | **PASS** [#719](https://github.com/iamaman11/okx/pull/719), [#720](https://github.com/iamaman11/okx/pull/720) | **PASS** [#46324606637](https://github.com/iamaman11/okx/actions/runs/46324606637) | **PASS** [CONTROL receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7264707660) | **PASS** [guarded Edge](https://github.com/iamaman11/okx/actions/runs/46325128277) and authenticated multi-fold canaries | **PASS** Engine PID/executable SHA unchanged |
| `research.portfolio_anchor_transfer` | **PASS** [#722](https://github.com/iamaman11/okx/pull/722) | **PASS** [#46328588925](https://github.com/iamaman11/okx/actions/runs/46328588925) | **PASS** [CONTROL receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7265299753) | **PASS** [Edge deploy](https://github.com/iamaman11/okx/actions/runs/46329147574) and authenticated canary | **PASS** Engine PID/executable SHA unchanged |
| `research.pin_dataset` | **PASS** [#724](https://github.com/iamaman11/okx/pull/724), baseline [#725](https://github.com/iamaman11/okx/pull/725) | **PASS** [#46337314646](https://github.com/iamaman11/okx/actions/runs/46337314646) | **PASS** [CONTROL receipt](https://github.com/iamaman11/okx/issues/12#issuecomment-7266565922) | **PASS** [Edge deploy](https://github.com/iamaman11/okx/actions/runs/46337884486), source-to-portfolio canary | **PASS** independent Engine PID/SHA unchanged |

**P1-D1 is independently accepted (2026-11-30 UTC).**
`research.joint_gate_portfolio_backtest` now has its own **PASS**
code/CI/installation/live/physical evidence matrix in
[`joint-gate-portfolio-backtest.md`](joint-gate-portfolio-backtest.md)
and a separate [typed contract](../../research-joint-gate-portfolio.md).
The previous PASS rows above remain unchanged; P1-D1 uses its own
exact-tree CI, CONTROL receipt and authenticated AND/OR canary evidence.

The first row refers to the **exact accepted P1-B1 source tree**
`fed1e27cae16fb18ecea1867359d075f45d1549d`, merged in `main` as
`29a528629134c75941a099b361990b22467a96c9`. They are supported by
independent Windows CI, CONTROL Research-only installation, guarded production
Edge deployment, authenticated live Research execution and Windows Engine
process inspection. See the [dated physical evidence on #537](https://github.com/iamaman11/okx/issues/537#issuecomment-7263675303).

The second matrix row has its **own** source-tree and live acceptance evidence:
P1-C1 base [#719](https://github.com/iamaman11/okx/pull/719) merged into
`main` as `5a300fa…` (tree `22dbc…`); the accepted hotfix
[#720](https://github.com/iamaman11/okx/pull/720) merged as
`7828975855ee5bf18eef3723359344464403905e` (tree
`aedf4c09292504c49ae1a749acfc35806267d39e`). The original P1-B1
PASS proof remains independently valid.

### Physical canary — 2026-11-30

- Exactly two distinct, SHA-pinned closed-bar SPOT sources with shared USDT
  quote and matching 120-hour grid: BTC-USDT
  `sha256:32b7b422a6f3d9250cf40c60acf14312648e5278d8f03202d32d05a9ad2aefa4`
  and ETH-USDT
  `sha256:dec28734e65b591fbaffb0d6c5afb65d9d1413bfc82aeb44452272b4f6e3249c`.
  Both source checksums are verified. The ETH dataset was independently
  captured and exported through live Research job
  `6eecab635a5ea5cb1bb93f6caf902f71f8c7bfecd3f3480e63258f1238d10dfb`.
- Authenticated `research.portfolio_backtest` job
  `b1035cf6dccf302bbb1de8c6f3884396dce51e97b1c72e3fd10c9f32aefe1468`
  completed with immutable result
  `sha256:30a52fc1bac2015f7c707f759c780d98ed19cb465fa59840d3d887f80244e0d4`.
  The two native rolling-quantile graphs targeted at most 60% BTC and 40%
  ETH, with unassigned capital in USDT. Assumed taker fee was 5 bps and
  adverse slippage 2 bps; each 70/30 train/OOS phase started with fresh
  10,000 USDT.
- Modelled train: 51 fills, 31 rebalances, net PnL
  `-439.5362781815762` USDT (-4.3954%). Modelled OOS: 30 fills,
  17 rebalances, net PnL `+74.5008443891103` USDT (+0.7450%),
  joint close-to-close max drawdown 1.5956%. The OOS 50/50 buy-and-hold
  baseline returned -3.1645%; the all-cash baseline returned 0%.
  These are outputs of this **one historical counterfactual simulation**,
  not a trading recommendation or profitability forecast.
- `result(view="summary"|"trades"|"equity")` returned readable, paginated
  results (81 total modelled trades). The full immutable
  `result(view="export")` verified **both** source checksums and
  `semantic_reexecution_verified=true`, with exactly **two** verified replay
  windows. Its overall `status=partial` / `integrity.quality=partial` is
  **expected and retained** because historical candle publication time is
  *not* verified; `reason_code=null` and the replay itself is proven.
  Nonzero maker fee failed at the typed Edge boundary, and an exact
  idempotent retry reused the original job/result.
- The independently inspected Engine process kept PID `13048`, start time
  `2026-11-29T16:04:10.8018553+03:00`, and executable SHA-256
  `1afb9370c64d2b2db68fe6aeebddcdfdb55a653e3f52e65ea2420e0750d06031`
  before and after Research-only install and live canary. No real orders
  were issued; the result asserts `trading_authority=false` and
  `side_effects=none`. The independent measurement verifies Engine
  **process/binary identity**; it is not a byte-for-byte financial-SQLite
  attestation or proof of historical venue fills.

### P1-C1 physical canary — accepted #720 source tree

- Windows Research Ready [CI #46324606637](https://github.com/iamaman11/okx/actions/runs/46324606637)
  **PASS** with 368 tests. CONTROL installed **Research only**;
  [receipt on #12](https://github.com/iamaman11/okx/issues/12#issuecomment-7264707660)
  records Research worker PID `26420` and executable SHA-256
  `884cb89c2bb11e30d07ca9be81ac98e9f62145f0bbcad365f079bc5f33cfe5c8`.
  Guarded production Edge [run #46325128277](https://github.com/iamaman11/okx/actions/runs/46325128277)
  **PASS**; live requests used the installed worker and authenticated MCP.
- The maximum-config live experiment used two different SHA-pinned closed-bar
  SPOT datasets on an identical **360-bar BTC-USDT/ETH-USDT** grid, with
  dataset-artifact SHA prefixes `355916b4…` and `4db5c1a0…`, **four
  expanding folds and eight candidates** (seven alternatives plus `base`).
  Job `93835f7b395d1eaf415a9429383e4447bb382c64a797963db17a976a667755fd`
  completed with immutable result
  `sha256:e7583a7d635ed26e7e48dde963305aec1833418c29092bc966734fbed5128b0a`.
  `result(view="summary")` was **9,594 bytes**, `view="export"`
  **9,958 bytes**; semantic reexecution of selection/folds/stresses and
  **both** original source checksums returned verified `true`. Signed
  pagination exposed **820 modelled trade rows** and **1,230 equity rows**;
  a forged cursor failed with `INVALID_CURSOR`.
- A second authenticated three-fold/three-candidate experiment completed
  independently (job prefix `08a6bb6…`, immutable result prefix
  `sha256:e78db1…`), with compact Summary/Export responses of **5,406** and
  **5,696 bytes** respectively. These are counterfactual model outputs,
  not evidence of actual exchange fills.
- Independent physical inspection found the **Engine unchanged**: PID
  `13048` and executable SHA-256
  `1afb9370c64d2b2db68fe6aeebddcdfdb55a653e3f52e65ea2420e0750d06031`.
  No account/order authority was granted by the Research experiment. This
  checks Engine process/binary isolation, **not** byte-for-byte identity of
  its financial SQLite. Overall `quality=partial` is the correct result:
  `historical_publication_verified=false` even though source checksums and
  replay economics were verified.
- The public v1 Summary/Export projection is intentionally compact and fits
  the MCP response budget. It reports selection, per-fold PnL/return/drawdown,
  buy-and-hold/cash baselines, cost-stress results, source identities and
  semantic-integrity flags; **it does not inline the complete per-fill fees,
  turnover, full Decimal cashflow trace or producer provenance**. Those
  detailed values belong to retained immutable Research root/fold artifacts;
  signed `trades`/`equity` views page their corresponding rows. A compact
  `Export` means *fully verified recomputation*, not a full raw-artifact dump.

## User result and deliberately narrow scope

One asynchronous `research.portfolio_backtest` submission consumes **exactly
two different, immutable, SHA-256 pinned SPOT OHLCV sources**. The instruments
must have the same quote currency, bar duration, start/end bounds and exact
closed-candle grid. There is one cash balance in that quote currency and two
nonnegative base-asset inventories; no FX, shorts, leverage, lending,
derivatives, funding, real orders, shared exchange account, or auto-execution.

The existing typed causal graph evaluator is compiled independently for each
source. Each graph projects a Boolean/Event signal (true/false/unknown), not
a monetary order. A versioned signal-weight mapping converts true/false to
per-instrument target weights in **integer basis points** (0–10000). The
remaining share is implicit cash. The call accepts no arbitrary executable
script or novel math DSL.

The strict Native/Edge request includes:

| Input | Contract |
| --- | --- |
| `idempotency_key` | Existing bounded Research work key, stable for retries |
| `primary`, `secondary` | Existing `JointPinnedPort`: instrument, timeframe/range, immutable `artifact_id` |
| `primary_graph`, `secondary_graph` | Existing `GraphSignalSpec`, Boolean 1/0, missing `hold`, no future-return label |
| `primary_weights`, `secondary_weights` | `PortfolioSignalWeights { on_true_bps, on_false_bps }`, both integers 0–10000 |
| `rules` | `PortfolioExecutionRules`: positive decimal-string `primary_lot_size`, `secondary_lot_size`, `min_notional_quote` (quote currency) |
| `costs` | Existing explicit `ResearchCosts`, **market/taker fills only**: `maker_fee_bps=0` required at preflight (unused), assumed taker fee and adverse slippage; SPOT funding not applicable |
| `data_mode` | Only `counterfactual` until historical rule/publication evidence exists |

All four combinations of true/false weights must sum to at most 10,000 bps;
do not silently renormalize, borrow or synthesize cash. Rules and costs are
counterfactual assumptions, **not verified historical venue constraints**.
Each request must fail closed on unknown fields, malformed decimals, negative
or nonfinite costs, duplicate instruments, mismatched SPOT/quote basis,
mixed grids/ranges, excessive bars/graph work, and unavailable source proof
before expensive replay or durable job admission. **P1-B1 v1 accepts at most
8,192 bars per source** (and at most 16,384 across the pair), a deliberately
tighter admission bound so semantic export can be guaranteed for *every*
accepted job without silently skipping over-budget reexecution. Reject larger
declared ranges before source I/O. Refuse nonzero maker fee rather than
silently accepting a model that never places maker/limit orders.

## Typed exposure and next-open causal semantics

`TargetExposureV1` has three distinct states:

- `set_weights { primary_bps, secondary_bps }`: a positive target, or explicit
  `0/0` liquidation to cash; cash is the unassigned share.
- `no_trade`: intentional hold of the **actual existing inventories**, not a
  zero-weight target.
- `unknown { reason }`: a missing/unverified signal or other incomplete
  decision. It never means flat, a synthetic false signal, or permission to
  fill. The reason remains in diagnostics.

A signal observed on **closed bar `t`** can affect only the **open of bar
`t+1`**. The desired **base-asset quantities are fixed at close `t`** from
that close's marked NAV, both completed close prices, and target weights.
The following opening price may change the fill, fees, available cash and
achieved weights, **but cannot retroactively change the closed-bar quantity
intent**. No same-close fill, lookahead, interpolation across missing bars or
unverified publication timing is implied. Both graphs run on their native
closed bars; the first release requires identical grids rather than creating
another multi-timeframe join.

The default v1 rebalance policy is **event-driven, on a changed known
target**, not an automatic per-bar correction of weights drifting with market
prices. A repeated unchanged target and `no_trade`/`unknown` do not create
trades. At a valid changed target the closed-bar calculation fixes desired
base quantities once. On the **next opening** the executor sells reductions
first, then buys as much of those precomputed quantities as available cash
permits, including assumed taker fees. It must never recompute desired units
from the next open. Lot floors and minimum notional may leave underweight
positions or extra cash; report actual achieved weights and skipped fills.
Neither the next opening mark nor sequential fill cash may back-propagate into
the original signal, target weight or quantity intent.

The single Research-owned ledger must enforce, with checked `Decimal` math:

```text
cash_after = cash_before + sell_proceeds - buy_payments - total_fees
NAV(t)     = cash(t) + BTC_units(t) * BTC_mark(t)
                    + ETH_units(t) * ETH_mark(t)
cash >= 0; BTC_units >= 0; ETH_units >= 0
```

The example symbols identify **two different base assets**, not a restriction
to BTC/ETH. Transaction cash uses adverse slippage-adjusted fill prices;
equity is marked at the relevant candle close and explicitly includes any
cost-induced loss. Drawdown is calculated **close-to-close** from the **joint**
equity curve, not from intrabar highs/lows and not by summing two independent
drawdowns. Prices, quantities, expenses and
exact NAV/cash should have canonical decimal-string evidence; `f64` may be
used only for graph signals and derived finite-valued statistics.

## Train, OOS and immutable results

The first policy uses the existing chronological 70/30 split, with a frozen
weight mapping established without looking at the holdout. The train ledger
and OOS ledger are independent starting-capital experiments; the earlier bars
may warm up indicators but must not contribute OOS money or selection. The
report labels their boundaries and exactly two comparable counterfactual
baselines: **100% quote cash (no trades)** and **50%/50% primary/secondary
buy-and-hold (0% target cash)**, each seeded with fresh 10,000 quote at the
same train/OOS entry and applying the **same lot size, minimum notional,
taker fee and adverse slippage** as the strategy. Buy-and-hold performs its
initial allocation and then holds; it must not silently rebalance each bar.
The report also exposes expense assumptions, missing-signal counts, actual
turnover, net PnL, joint max drawdown and absence of trading side effects.

Research Service owns pinned-source verification, bounded CPU work, job
SQLite, cancellation, result artifact retention and typed errors. Strategy
Core owns pure graph/target rules; `okx-research` owns the pure modelled
money ledger; Research Service persists the immutable output. Edge projects
the strict request and pages signed read-only results. The strict v1 budget
must make `research.result(view="export")` **semantically reexecute every
accepted same-version portfolio result**, including original sources,
signals, cash, trade and equity; a hash-only readback cannot count as this
proof. For a future archived/unsupported replay version an explicit
`NotPerformed(reason)` is honest, but an already accepted in-budget v1
result must not claim a budget-based non-proof. No extra Worker, DB,
compiler, schema registry, or trading path is justified.

The result must retain both pinned dataset IDs/digests, graph IDs and
versions, replay/fee/rules versions, split policy, assumptions and the final
SHA content address. Publication-time evidence remains unverified. OOS is
not statistical significance or a prediction of future profitability.

## Numerical and operational acceptance matrix

1. Independent exact arithmetic oracle: initial 10,000 quote, BTC weight
   40%, ETH 30%, cash 30%; **decision close** BTC 100, ETH 50; the following
   open remains BTC 100, ETH 50; zero fee/slippage;
   expected inventory 40 BTC and 60 ETH, cash 3,000; next close BTC 110,
   ETH 45 gives exact NAV **10,100** and return **+1%**. Compare to a
   separately written oracle, not only two calls to the same ledger.
2. With nonzero taker fees/slippage, verify each signed fill, fee, cash
   identity and marked NAV; sell-before-buy transitions cannot overdraw cash.
   Quantity step/minimum notional and rounding produce explicit skipped-trade
   reasons and truthful achieved weights. Reject `maker_fee_bps != 0`; the v1
   executor must not invent maker fills or limit-order fee economics.
3. Distinguish `set_weights(0,0)`, `no_trade` and `unknown`; changing only
   a future candle cannot alter any prior target, fill or NAV. Never trade at
   signal close or on missing observations. **Future-open poison:** keep the
   closed-bar history, decision NAV, signals and weights fixed, then change
   only the next opening prices. Assert that the original desired base-unit
   quantities and their hash remain identical, even when changed opening
   execution prices legitimately alter actual fills, cash-limited buys,
   fees and subsequent NAV.
   Separately poison prices while keeping the *known target unchanged*:
   weight drift alone must not trigger another rebalance.
4. Refuse negative inventory/cash, weights over 100%, SPOT/SWAP mismatch,
   different quote currency, mismatched bar range/timeframe, unclosed/gapped
   inputs, invalid/corrupt/tampered SHA manifest, and nonexistent artifacts.
5. OOS is computed without holdout-dependent choice. Changing only the OOS
   suffix cannot alter train target, selection or identity. Score windows,
   fresh OOS capital and baseline calculations must be explicit.
6. Enforce the tighter **8,192 bars per source** (16,384 pair total) v1 cap,
   existing **8,000,000 graph-cell** admission and finite memory/CPU budgets
   *before* materializing large sources; account for two streams, both replay
   windows and **mandatory full semantic export proof**. The generic Research
   1,000,000 aggregate source-bar cap is not the effective P1-B1 v1 limit.
   Preserve Research's shared **4,096 MiB**, two-heavy-job admission,
   cancellation, typed budget errors and bounded MCP response/pagination.
7. Verify stable idempotency, process restart, artifact readback, full v1
   semantic export proof, invalid signed cursors, small
   result projections and full trace `request_id → job_id → source → graph
   → target → trade → ledger → result`.
8. Windows Research-only Ready CI, IPC, native unit/golden tests,
   architecture/dependency checks and Edge fixture/schema parity must PASS
   against an exact SHA/tree. Then use CONTROL to activate **Research only**,
   deploy changed Edge through the guarded workflow, and perform an actual
   authenticated MCP `portfolio_backtest` canary.
9. Record independent Windows evidence that Engine PID/executable digest did
   not change and that no Engine order/account/financial-SQLite write was
   caused by the experiment. **Do not mark PHYSICAL or LIVE PASS based on CI**.

The initial result is deliberately **counterfactual**; it is useful for
economic comparison of composed hypotheses, not a historical fill audit,
portfolio trading authority, cross-currency valuation, or proof of future
returns.

## P1-C1 — accepted portfolio walk-forward validation

The second matrix row is an **independent acceptance gate**, not an
amendment to P1-B1's previously observed PASS. The accepted opt-in
`validation.kind=expanding_walk_forward` extends the *same* strict Research
action with 2–4 chronological folds, one immutable default weight pair and
1–7 explicitly named alternative pairs, train-only deterministic selection,
fresh 10,000-quote OOS replay per fold, and adverse-fee/slippage sensitivity
without reselecting on OOS. Every candidate's four Boolean signal-state
weights must keep both SPOT allocations within 100% of the shared quote cash.

Requests without `validation` preserve existing P1-B1
schema, immutable hashes, result views, baseline accounting and exact
next-open semantics. The new result has its own versioned proof schema.

The **CODE** acceptance gates included strict Native/Edge contract parity,
the independent arithmetic/fold-boundary oracle, future-suffix poisoning,
train-only candidate selection and tie rules, exact Decimal cash/fee
reconciliation, no financial-Engine dependency, budget/cancellation tests,
source SHA/retention/restart, and **full** fold/selection/stress semantic
reexecution in Export. One verified source plus a hash-only export is not
enough. Unsupported historical publication timing and statistical
significance must remain explicit rather than passing as verified.

**INSTALLED**, **EDGE LIVE** and **PHYSICAL** are independently marked PASS
for the accepted #720 tree by the exact-tree Windows Ready CI, CONTROL
receipt, guarded Edge deployment, authenticated two-source **360-bar**
multi-fold canaries, forged-cursor rejection and unchanged Engine PID/SHA
above. The old 120-bar P1-B1 canary was insufficient for this validation:
the longer pinned source pair is the relevant P1-C1 live evidence. These
checks still cannot establish financial-SQLite byte identity, historical
candle publication timestamps or actual exchange execution.

The complete intended request/output and model limits are in
[`docs/research-portfolio-validation.md`](../../research-portfolio-validation.md).

## P1-C2 — accepted frozen portfolio anchor transfer

The **third acceptance row is independent** of P1-B1/P1-C1's physical PASS
proof. `research.portfolio_anchor_transfer` is a new typed Research-only
action: reference one already-completed, immutable P1-C1 validation job and
result, freeze the candidate chosen on its **last fold's training prefix**,
then replay that same allocation mapping, two causal graphs, rules and costs
across **2–4 later, disjoint, directly SHA-pinned two-SPOT periods**. There is
no target-period ranking, fitting, portfolio optimization or real execution.

Every target shares the anchor's instrument order, quote currency, economic
basis and timeframe. Target pairs are exact closed-bar grids, strictly later
than the complete anchor period and ordered without overlap; no reuse of a
previous source artifact. Each period has fresh **10,000 quote** in the same
Decimal shared-cash/next-open ledger, with independent 50/50 buy-and-hold,
all-cash and three adverse-cost stress comparisons. Returns are independent
experiments, **not compounded** or proof of statistical significance.

**Independent P1-C2 acceptance: PASS on 2026-11-30 UTC.** The canonical
merge [#722](https://github.com/iamaman11/okx/pull/722) is
`26a9ad06ddc91e92c550037dc0e3cd2411022e7d` with exact CI-tested tree
`17d6d2810f9e49c0e75e600be3e0755807044026`. Windows Ready
[CI #46328588925](https://github.com/iamaman11/okx/actions/runs/46328588925)
passed 379 Research service tests (0 failed, 2 intentionally ignored),
Rustfmt/Clippy, IPC, Research-only component, architecture and Edge checks.
CONTROL [installed only Research](https://github.com/iamaman11/okx/issues/12#issuecomment-7265299753)
from artifact `15337231797` with PID `29944` and executable SHA-256
`5dd905f61f7dc00b9ecf9be9a1d935de5539fe2dc3590d00e5247a5741e200c6`;
the guarded [Edge deployment #46329147574](https://github.com/iamaman11/okx/actions/runs/46329147574)
also passed.

The authenticated live canary referenced the already accepted P1-C1
four-fold/eight-candidate anchor `93835f7b395d1eaf415a9429383e4447bb382c64a797963db17a976a667755fd`
(result `sha256:e7583a7d635ed26e7e48dde963305aec1833418c29092bc966734fbed5128b0a`).
Its last-fold **train-only** winner `candidate_0_xxxxxxxxxxxxxxxxxxxx`
froze BTC/ETH true-signal allocations at 25%/35%, false-signal at 0%/0%.
Four newly SHA-pinned public OKX 1h, `confirm=1` BTC/ETH datasets covered
two non-overlapping **58-bar** later windows (2026-11-25 00:00 to
2026-11-27 10:00 UTC and 2026-11-27 10:00 to 2026-11-29 20:00 UTC).
Their manifest SHA prefixes were `43d39630…`, `5936bc3e…`, `3f34ba6c…`,
`454470b1…`. Existing Rust BTC/ETH evidence proved the one-off
capture's page/manifest SHA-encoding compatibility before all eight new
content-addressed files were published with exclusive, atomic readback.

The new job `0736a6df0fed40049690eefcd94b96398e51f869c30735fb95e521d1d852252e`
completed with immutable result
`sha256:53950da03b921029c8cb00fe778d9885a7a36861691395c9443c6641c26024cf`.
Each period had **53 scored bars and its own fresh 10,000 USDT cash ledger**:

| Later window | Frozen selected PnL | Modelled fees | Modelled fills | 50/50 buy-and-hold PnL | All-cash PnL |
| --- | ---: | ---: | ---: | ---: | ---: |
| Nov 25–27 | +40.5226248319185 USDT | 43.3288401382815 | 37 | +398.8942489473723 | 0 |
| Nov 27–29 | +14.6985560561651 USDT | 30.4316476520349 | 24 | +139.7993494418316 | 0 |

Both periods were modestly positive for the frozen allocation, **neither
beat buy-and-hold**; adverse frozen-cost stresses made both net PnLs
negative. The semantic `Export` checked all original/target source SHA,
last-fold train-only selection, both independent strategy and buy/hold/cash
ledgers and three stresses per period:
`source_checksums_verified=true`,
`anchor_semantic_reexecution_verified=true`,
`semantic_reexecution_verified=true`,
`semantic_reexecution_windows_verified=2`. Full signed pagination yielded
**61 trade rows / 4 pages**, **106 equity rows / 6 pages** and the upgraded
P1-C1 `variants` view exposed **56 exact economic rows / 7 pages**.
An altered cursor failed with `INVALID_CURSOR`; an unknown cost override
was rejected by the strict Edge schema, and an exact idempotent retry
returned the same job/result.

Independent Windows inspection before and after installation, publication
and the canary confirmed the unchanged Engine PID `13048`, start time
`2026-11-29T16:04:10.8018553+03:00`, executable SHA-256
`1afb9370c64d2b2db68fe6aeebddcdfdb55a653e3f52e65ea2420e0750d06031`.
No order or account authority was granted. **Overall Export quality remains
partial by design**: historical candle publication times, actual exchange
fills, financial-SQLite byte identity, future alpha, compounded NAV and
pooled statistical significance are not proven. Full independent
[physical evidence on #537](https://github.com/iamaman11/okx/issues/537#issuecomment-7265361911).
See [`docs/research-portfolio-anchor-transfer.md`](../../research-portfolio-anchor-transfer.md).

## P1-C3 — public Research SPOT source intake and bounded discovery

The fourth acceptance row is a **new independent stage**, not a retroactive
extension of P1-C2's accepted physical proof. `research.pin_dataset` obtains
native confirmed-closed OKX public SPOT OHLCV directly, validates one strict
finite time grid, and publishes a versioned SHA-pinned Research dataset for
subsequent `portfolio_backtest`, validation, and anchor transfer. Users should
not need a one-off private evidence publisher to repeat the workflow.

`research.capabilities(section="overview")` is the compact discovery path;
individual named sections preserve the complete actionable descriptors, while
the old no-section response retains its contract for existing consumers.
The Research owner, typed Edge, evidence store and current job/resource
limits are reused, with no financial Engine/SQLite involvement. Historical
publication timing remains unverified even when OKX reports each candle
as closed. See [`docs/research-pinned-dataset-intake.md`](../../research-pinned-dataset-intake.md)
for the strict input, resource, lineage and required test contract.

**P1-C3 accepted on 2026-11-30** with its own evidence, independently of
P1-B1/P1-C1/P1-C2. The [exact-tree Ready CI](https://github.com/iamaman11/okx/actions/runs/46337314646)
passed in **4m01s** (under the hard five-minute limit), including independent
Windows Research, IPC, Clippy and component jobs. PR [#724](https://github.com/iamaman11/okx/pull/724)
merged as `7f609a23665d7de3410d7b3ad0b935b01284c7d4` with verified
source tree `6777df313a23bb39c2dc268435a7752f43237566`.
[CONTROL](https://github.com/iamaman11/okx/issues/12#issuecomment-7266565922)
installed only Research; [Edge deployment](https://github.com/iamaman11/okx/actions/runs/46337884486)
passed. Authenticated live `pin_dataset` independently reproduced 58 closed
BTC-USDT and ETH-USDT bars with the exact prior source manifest IDs
`sha256:43d39630…` and `sha256:5936bc3e…`. Both exports rehashed the pages;
repeating the same idempotency key reused the original Research job.

The subsequent portfolio job produced two modelled next-open buys in each of
train and OOS; its full export verified both source checksums and **semantic
reexecution of two ledger windows**. Independent decimal arithmetic reproduced
train and OOS cash balances exactly. Windows process readback before and after
the canary proved Engine PID `13048` and binary SHA-256
`1afb9370c64d2b2db68fe6aeebddcdfdb55a653e3f52e65ea2420e0750d06031`
unchanged. Full job IDs, manifests, cashflow equalities, CONTROL receipts and
quality caveats are retained in the [P1-C3 physical evidence](https://github.com/iamaman11/okx/issues/537#issuecomment-7266621762).
Publication time, historical fee schedules and venue execution remain
**unverified**, and the model has no real-order authority.
