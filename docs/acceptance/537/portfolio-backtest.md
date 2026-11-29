# P1-B1 — two-SPOT shared-capital portfolio backtest

Governing acceptance: [#537](https://github.com/iamaman11/okx/issues/537).
Capability scope and ordering: [#684](https://github.com/iamaman11/okx/issues/684).
This is **one Research-only vertical slice**, not a second roadmap or
strategy/runtime framework. The action does not authorize orders, read an
account, change Engine/RiskBook, or touch Engine's financial SQLite.

| Action | Code/PR | Research Ready CI | Windows installed | Edge/live MCP | Physical Engine isolation |
| --- | --- | --- | --- | --- | --- |
| `research.portfolio_backtest` | **PENDING** | **PENDING** | **PENDING** | **PENDING** | **PENDING** |

Do not fill these cells from a local test or from a prior GraphGrid release.
Each requires evidence for this exact Git tree/component. Code merged into
`main` alone is not operational acceptance. **The P1-B1 end-to-end suite and
Windows/Edge physical acceptance remain pending** until independently observed
and recorded against the accepted release.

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
